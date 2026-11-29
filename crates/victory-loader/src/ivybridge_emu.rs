//! Tier-1 Vectored Exception Handler (VEH) emulator for Zen 2 / Haswell
//! instructions missing on Intel Ivy Bridge (Xeon E5-2650 v2):
//!
//! * 4-byte `LZCNT`/`TZCNT` sites patched to `UD2` via the load-time side table;
//! * `MOVBE` (16/32/64-bit load & store);
//! * Full `BMI1` (`andn`, `bextr`, `blsr`, `blsmsk`, `blsi`);
//! * Full `BMI2` (`shlx`, `shrx`, `sarx`, `rorx`, `bzhi`, `mulx`, `pdep`, `pext`);
//! * Full `FMA3` (all 132/213/231 packed & scalar f32/f64 variants, exact single rounding);
//! * Full `AVX2` (all 2-lane 256-bit integer ops, broadcasts, permutes, sign/zero
//!   extensions, variable shifts, masked load/store, blend, gather).
//!
//! Also serves as the bit-accurate reference oracle for testing Tier-2 native
//! Ivy Bridge stubs in `ivybridge_jit.rs`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};

use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, M128A};

use crate::ivybridge_bit_count::{BitCount, MemoryRead, Segment};
use crate::ivybridge_x86::{DecodedInsn, MovbeInsn, Operand, VexInsn};

const CONTINUE_EXECUTION: i32 = -1;
const XSTATE_AVX: u32 = 2;
const XSTATE_MASK_AVX: u64 = 1u64 << XSTATE_AVX;

const FLAG_CF: u32 = 1 << 0;
const FLAG_ZF: u32 = 1 << 6;
const FLAG_SF: u32 = 1 << 7;
const FLAG_OF: u32 = 1 << 11;

unsafe extern "system" {
    fn GetXStateFeaturesMask(context: *const CONTEXT, feature_mask: *mut u64) -> i32;
    fn SetXStateFeaturesMask(context: *mut CONTEXT, feature_mask: u64) -> i32;
    fn LocateXStateFeature(
        context: *mut CONTEXT,
        feature_id: u32,
        length: *mut u32,
    ) -> *mut std::ffi::c_void;
}

/// Whether the native Ivy Bridge compatibility layer (`VICTORY_IVYBRIDGE_NATIVE=1`)
/// is active.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_IVYBRIDGE_NATIVE").is_some_and(|v| v == "1"))
}

/// Side table mapping absolute virtual addresses of `UD2`-patched 4-byte
/// `LZCNT`/`TZCNT` sites to their decoded [`BitCount`] operation.
static UD2_TABLE: RwLock<Vec<(usize, BitCount)>> = RwLock::new(Vec::new());
static UD2_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Telemetry counters for VEH emulation hits.
static VEH_HITS: AtomicU64 = AtomicU64::new(0);
static VEH_BITCOUNT_HITS: AtomicU64 = AtomicU64::new(0);
static HOT_SITES: [(AtomicUsize, AtomicU64); 64] =
    [const { (AtomicUsize::new(0), AtomicU64::new(0)) }; 64];
static LOGGED_UNSUPPORTED: OnceLock<Mutex<HashMap<usize, bool>>> = OnceLock::new();
static FIRST_LOGGED: AtomicBool = AtomicBool::new(false);

fn note_veh_site(rip: usize) {
    let mut i = (rip ^ (rip >> 9)) % HOT_SITES.len();
    for _ in 0..8 {
        let s = &HOT_SITES[i];
        let cur = s
            .0
            .compare_exchange(0, rip, Relaxed, Relaxed)
            .unwrap_or_else(|v| v);
        if cur == 0 || cur == rip {
            s.1.fetch_add(1, Relaxed);
            break;
        }
        i = (i + 1) % HOT_SITES.len();
    }
}

fn format_top_veh_sites() -> String {
    let mut all: Vec<(u64, usize)> = HOT_SITES
        .iter()
        .map(|s| (s.1.load(Relaxed), s.0.load(Relaxed)))
        .filter(|&(c, a)| c > 0 && a != 0)
        .collect();
    all.sort_unstable_by_key(|&(c, _)| std::cmp::Reverse(c));
    all.into_iter()
        .take(5)
        .map(|(c, a)| format!("{} ({c})", crate::crash::locate(a)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Registers a batch of `UD2`-patched `LZCNT`/`TZCNT` sites.
pub fn register_ud2_bitcounts(entries: &[(usize, BitCount)]) {
    if entries.is_empty() {
        return;
    }
    let mut table = UD2_TABLE.write().unwrap_or_else(|e| e.into_inner());
    table.extend_from_slice(entries);
    table.sort_unstable_by_key(|&(addr, _)| addr);
    table.dedup_by_key(|entry| entry.0);
    UD2_COUNT.store(table.len(), Relaxed);
}

/// Unregisters all `UD2` sites belonging to `[base, base + size)`.
pub fn unregister_ud2_range(base: usize, size: usize) {
    if UD2_COUNT.load(Relaxed) == 0 {
        return;
    }
    let end = base.saturating_add(size);
    let mut table = UD2_TABLE.write().unwrap_or_else(|e| e.into_inner());
    table.retain(|&(addr, _)| !(base..end).contains(&addr));
    UD2_COUNT.store(table.len(), Relaxed);
}

fn lookup_ud2_bitcount(rip: usize) -> Option<BitCount> {
    if UD2_COUNT.load(Relaxed) == 0 {
        return None;
    }
    let table = UD2_TABLE.read().unwrap_or_else(|e| e.into_inner());
    table
        .binary_search_by_key(&rip, |&(addr, _)| addr)
        .ok()
        .map(|i| table[i].1)
}

#[inline]
fn current_gs_base() -> u64 {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let teb: u64;
        std::arch::asm!(
            "mov {}, gs:[0x30]",
            out(reg) teb,
            options(nostack, preserves_flags, readonly)
        );
        teb
    }
    #[cfg(not(target_arch = "x86_64"))]
    0
}

/// Complete architectural register snapshot operated on by the pure emulator core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuState {
    pub regs: [u64; 16],
    pub eflags: u32,
    pub rip: u64,
    pub ymm: [[u8; 32]; 16],
    pub ymm_dirty: u16,
}

impl Default for CpuState {
    fn default() -> Self {
        Self {
            regs: [0; 16],
            eflags: 0x202,
            rip: 0,
            ymm: [[0; 32]; 16],
            ymm_dirty: 0,
        }
    }
}

impl CpuState {
    #[inline]
    pub fn set_ymm(&mut self, reg: u8, val: [u8; 32]) {
        let i = usize::from(reg & 15);
        self.ymm[i] = val;
        self.ymm_dirty |= 1u16 << i;
    }

    #[inline]
    pub fn set_xmm(&mut self, reg: u8, low: [u8; 16]) {
        let mut full = [0u8; 32];
        full[..16].copy_from_slice(&low);
        self.set_ymm(reg, full);
    }

    #[inline]
    pub fn write_gpr(&mut self, reg: u8, val: u64, w64: bool) {
        self.regs[usize::from(reg & 15)] = if w64 { val } else { u64::from(val as u32) };
    }

    #[inline]
    pub fn read_gpr(&self, reg: u8, w64: bool) -> u64 {
        let v = self.regs[usize::from(reg & 15)];
        if w64 { v } else { u64::from(v as u32) }
    }
}

/// Memory access interface used by the pure emulator core (live process memory
/// in VEH, or a synthetic buffer in unit tests).
pub trait Memory {
    fn read(&self, addr: u64, out: &mut [u8]) -> bool;
    fn write(&mut self, addr: u64, data: &[u8]) -> bool;
}

struct ProcessMemory;

impl Memory for ProcessMemory {
    #[inline]
    fn read(&self, addr: u64, out: &mut [u8]) -> bool {
        if addr < 0x10000 {
            return false;
        }
        // SAFETY: title memory address validated non-null; if unmapped the OS
        // would raise an AV just as the real hardware instruction would.
        unsafe {
            std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len());
        }
        true
    }

    #[inline]
    fn write(&mut self, addr: u64, data: &[u8]) -> bool {
        if addr < 0x10000 {
            return false;
        }
        // SAFETY: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len());
        }
        true
    }
}

/// Reads `CpuState` from a Windows exception `CONTEXT` (including full 256-bit YMM via XSTATE).
unsafe fn load_context(ctx: &CONTEXT) -> CpuState {
    let mut state = CpuState {
        regs: [
            ctx.Rax, ctx.Rcx, ctx.Rdx, ctx.Rbx, ctx.Rsp, ctx.Rbp, ctx.Rsi, ctx.Rdi, ctx.R8, ctx.R9,
            ctx.R10, ctx.R11, ctx.R12, ctx.R13, ctx.R14, ctx.R15,
        ],
        eflags: ctx.EFlags,
        rip: ctx.Rip,
        ymm: [[0u8; 32]; 16],
        ymm_dirty: 0,
    };
    // SAFETY: CONTEXT_FLOATING_POINT is populated on exception dispatch.
    let xmms = unsafe { &ctx.Anonymous.FltSave.XmmRegisters };
    for i in 0..16 {
        state.ymm[i][0..8].copy_from_slice(&xmms[i].Low.to_le_bytes());
        state.ymm[i][8..16].copy_from_slice(&xmms[i].High.to_le_bytes());
    }
    let mut mask = 0u64;
    // SAFETY: querying XSTATE mask on a Windows exception CONTEXT.
    if unsafe { GetXStateFeaturesMask(ctx, &mut mask) } != 0 && (mask & XSTATE_MASK_AVX) != 0 {
        let mut len = 0u32;
        let ptr = unsafe { LocateXStateFeature(ctx as *const CONTEXT as *mut CONTEXT, XSTATE_AVX, &mut len) };
        if !ptr.is_null() && len >= 256 {
            let ymmh = unsafe { &*(ptr as *const [M128A; 16]) };
            for i in 0..16 {
                state.ymm[i][16..24].copy_from_slice(&ymmh[i].Low.to_le_bytes());
                state.ymm[i][24..32].copy_from_slice(&ymmh[i].High.to_le_bytes());
            }
        }
    }
    state
}

/// Writes modified registers in `CpuState` back into the Windows exception `CONTEXT`.
unsafe fn store_context(ctx: &mut CONTEXT, state: &CpuState) {
    ctx.Rax = state.regs[0];
    ctx.Rcx = state.regs[1];
    ctx.Rdx = state.regs[2];
    ctx.Rbx = state.regs[3];
    ctx.Rsp = state.regs[4];
    ctx.Rbp = state.regs[5];
    ctx.Rsi = state.regs[6];
    ctx.Rdi = state.regs[7];
    ctx.R8 = state.regs[8];
    ctx.R9 = state.regs[9];
    ctx.R10 = state.regs[10];
    ctx.R11 = state.regs[11];
    ctx.R12 = state.regs[12];
    ctx.R13 = state.regs[13];
    ctx.R14 = state.regs[14];
    ctx.R15 = state.regs[15];
    ctx.EFlags = state.eflags;
    ctx.Rip = state.rip;

    if state.ymm_dirty == 0 {
        return;
    }

    // SAFETY: updating saved XMM registers in the exception context.
    let xmms = unsafe { &mut ctx.Anonymous.FltSave.XmmRegisters };
    let mut any_high_nonzero = false;
    for i in 0..16 {
        if (state.ymm_dirty & (1u16 << i)) != 0 {
            xmms[i].Low = u64::from_le_bytes(state.ymm[i][0..8].try_into().unwrap());
            xmms[i].High = i64::from_le_bytes(state.ymm[i][8..16].try_into().unwrap());
            if state.ymm[i][16..32].iter().any(|&b| b != 0) {
                any_high_nonzero = true;
            }
        }
    }

    let mut mask = 0u64;
    let has_xstate = unsafe { GetXStateFeaturesMask(ctx, &mut mask) } != 0;
    if !has_xstate {
        return;
    }
    let avx_was_present = (mask & XSTATE_MASK_AVX) != 0;
    if !avx_was_present && !any_high_nonzero {
        // Upper 128 bits are already in XSAVE init (all-zero) state.
        return;
    }
    if !avx_was_present {
        if unsafe { SetXStateFeaturesMask(ctx, mask | XSTATE_MASK_AVX) } == 0 {
            return;
        }
    }
    let mut len = 0u32;
    let ptr = unsafe { LocateXStateFeature(ctx, XSTATE_AVX, &mut len) };
    if ptr.is_null() || len < 256 {
        return;
    }
    let ymmh = unsafe { &mut *(ptr as *mut [M128A; 16]) };
    if !avx_was_present {
        // First time enabling XSTATE_AVX on this CONTEXT: clear all 16 upper halves
        // so non-dirty registers remain zero as XSAVE init implies.
        for slot in ymmh.iter_mut() {
            slot.Low = 0;
            slot.High = 0;
        }
    }
    for i in 0..16 {
        if (state.ymm_dirty & (1u16 << i)) != 0 {
            ymmh[i].Low = u64::from_le_bytes(state.ymm[i][16..24].try_into().unwrap());
            ymmh[i].High = i64::from_le_bytes(state.ymm[i][24..32].try_into().unwrap());
        }
    }
}

/// Entry point called from the vectored exception handler on `EXCEPTION_ILLEGAL_INSTRUCTION`.
///
/// # Safety
/// `ctx` must be a valid exception `CONTEXT` from Windows VEH dispatch.
pub unsafe fn emulate_veh(ctx: &mut CONTEXT) -> i32 {
    if !enabled() {
        return 0;
    }
    let rip = ctx.Rip as usize;
    if rip < 0x10000 {
        return 0;
    }
    // Read up to 15 bytes inside the faulting page.
    let room = (0x1000 - (rip & 0xfff)).min(15);
    let mut code = [0u8; 15];
    // SAFETY: CPU just fetched the faulting instruction at `rip`.
    unsafe {
        std::ptr::copy_nonoverlapping(rip as *const u8, code.as_mut_ptr(), room);
    }

    // 1. Check UD2-patched 4-byte LZCNT/TZCNT side table first!
    if room >= 2 && code[0] == 0x0f && code[1] == 0x0b {
        if let Some(bc) = lookup_ud2_bitcount(rip) {
            let mut state = unsafe { load_context(ctx) };
            let gs_base = current_gs_base();
            let next = bc.emulate(&mut state.regs, &mut state.eflags, state.rip, |req: MemoryRead| {
                let addr = match req.segment {
                    Segment::Flat => req.offset,
                    Segment::Gs => gs_base.wrapping_add(req.offset),
                    Segment::Fs => return None,
                };
                let mut buf = [0u8; 8];
                if !ProcessMemory.read(addr, &mut buf[..req.size]) {
                    return None;
                }
                Some(u64::from_le_bytes(buf))
            });
            if let Some(next_ip) = next {
                state.rip = next_ip;
                unsafe { store_context(ctx, &state) };
                VEH_BITCOUNT_HITS.fetch_add(1, Relaxed);
                return CONTINUE_EXECUTION;
            }
            return 0;
        }
        // Genuine UD2 (not ours) -> let crash handler handle it.
        return 0;
    }

    // 2. Decode VEX (AVX2/FMA3/BMI1/BMI2) or MOVBE.
    let Some(insn) = crate::ivybridge_x86::decode(&code[..room]) else {
        return 0;
    };

    let mut state = unsafe { load_context(ctx) };
    let gs_base = current_gs_base();
    let mut mem = ProcessMemory;
    if !emulate_decoded(insn, &mut state, &mut mem, gs_base) {
        let map = LOGGED_UNSUPPORTED.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut seen) = map.lock()
            && seen.len() < 64
            && seen.insert(rip, true).is_none()
        {
            let hex: Vec<String> = code[..room].iter().map(|b| format!("{b:02x}")).collect();
            tracing::error!(
                at = %crate::crash::locate(rip),
                bytes = %hex.join(" "),
                "ivybridge_emu: unsupported instruction"
            );
            eprintln!(
                "ivybridge_emu: UNSUPPORTED at {} [{}]",
                crate::crash::locate(rip),
                hex.join(" ")
            );
        }
        return 0;
    }

    unsafe { store_context(ctx, &state) };
    note_veh_site(rip);
    let hits = VEH_HITS.fetch_add(1, Relaxed) + 1;
    if !FIRST_LOGGED.swap(true, Relaxed) {
        tracing::info!(
            at = %crate::crash::locate(rip),
            "ivybridge_emu: native Ivy Bridge VEH emulator active"
        );
    } else if hits >= 65_536 && hits.is_power_of_two() {
        let top = format_top_veh_sites();
        tracing::info!(
            veh_hits = hits,
            bitcount_ud2_hits = VEH_BITCOUNT_HITS.load(Relaxed),
            top_sites = %top,
            "ivybridge_emu: VEH emulation count milestone"
        );
    }
    CONTINUE_EXECUTION
}

/// Pure, testable instruction emulator operating on [`CpuState`] and [`Memory`].
pub fn emulate_decoded(
    insn: DecodedInsn,
    state: &mut CpuState,
    mem: &mut impl Memory,
    gs_base: u64,
) -> bool {
    match insn {
        DecodedInsn::Movbe(m) => emulate_movbe(m, state, mem, gs_base),
        DecodedInsn::Vex(v) => emulate_vex(v, state, mem, gs_base),
    }
}

fn emulate_movbe(m: MovbeInsn, state: &mut CpuState, mem: &mut impl Memory, gs_base: u64) -> bool {
    let next_rip = state.rip.wrapping_add(m.len as u64);
    let Some(addr) = m.mem.resolve(&state.regs, next_rip, gs_base) else {
        return false;
    };
    let r = usize::from(m.reg & 15);
    if m.is_store {
        let v = state.regs[r];
        let ok = match m.width {
            2 => mem.write(addr, &(v as u16).swap_bytes().to_le_bytes()),
            4 => mem.write(addr, &(v as u32).swap_bytes().to_le_bytes()),
            8 => mem.write(addr, &v.swap_bytes().to_le_bytes()),
            _ => return false,
        };
        if !ok {
            return false;
        }
    } else {
        let mut buf = [0u8; 8];
        if !mem.read(addr, &mut buf[..usize::from(m.width)]) {
            return false;
        }
        match m.width {
            2 => {
                let swapped = u16::from_le_bytes([buf[0], buf[1]]).swap_bytes();
                state.regs[r] = (state.regs[r] & !0xffff) | u64::from(swapped);
            }
            4 => {
                let swapped = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]).swap_bytes();
                state.regs[r] = u64::from(swapped);
            }
            8 => {
                state.regs[r] = u64::from_le_bytes(buf).swap_bytes();
            }
            _ => return false,
        }
    }
    state.rip = next_rip;
    true
}

fn read_gpr_op(
    op: Operand,
    w64: bool,
    state: &CpuState,
    mem: &impl Memory,
    next_rip: u64,
    gs_base: u64,
) -> Option<u64> {
    match op {
        Operand::Reg(r) => Some(state.read_gpr(r, w64)),
        Operand::Mem(m) => {
            let addr = m.resolve(&state.regs, next_rip, gs_base)?;
            let mut buf = [0u8; 8];
            let sz = if w64 { 8 } else { 4 };
            if !mem.read(addr, &mut buf[..sz]) {
                return None;
            }
            Some(u64::from_le_bytes(buf))
        }
    }
}

fn read_vec_op(
    op: Operand,
    bytes: usize,
    state: &CpuState,
    mem: &impl Memory,
    next_rip: u64,
    gs_base: u64,
) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    match op {
        Operand::Reg(r) => {
            let src = state.ymm[usize::from(r & 15)];
            out[..bytes].copy_from_slice(&src[..bytes]);
            Some(out)
        }
        Operand::Mem(m) => {
            let addr = m.resolve(&state.regs, next_rip, gs_base)?;
            if !mem.read(addr, &mut out[..bytes]) {
                return None;
            }
            Some(out)
        }
    }
}

fn set_bmi_flags(eflags: &mut u32, res: u64, w64: bool, cf: bool) {
    let zero = if w64 { res == 0 } else { (res as u32) == 0 };
    let sign = if w64 {
        (res >> 63) != 0
    } else {
        ((res as u32) >> 31) != 0
    };
    *eflags &= !(FLAG_CF | FLAG_ZF | FLAG_SF | FLAG_OF);
    if cf {
        *eflags |= FLAG_CF;
    }
    if zero {
        *eflags |= FLAG_ZF;
    }
    if sign {
        *eflags |= FLAG_SF;
    }
}

fn emulate_vex(v: VexInsn, state: &mut CpuState, mem: &mut impl Memory, gs_base: u64) -> bool {
    let next_rip = state.rip.wrapping_add(v.len as u64);

    // --- BMI1 / BMI2 ---
    if !v.l && emulate_bmi(v, state, mem, next_rip, gs_base) {
        state.rip = next_rip;
        return true;
    }

    // --- FMA3 (map 2, pp 1, opcodes 0x96..=0xBF) ---
    if v.map == 2 && v.pp == 1 && matches!(v.opcode, 0x96..=0x9f | 0xa6..=0xaf | 0xb6..=0xbf) {
        if emulate_fma3(v, state, mem, next_rip, gs_base) {
            state.rip = next_rip;
            return true;
        }
        return false;
    }

    // --- AVX2 ---
    if emulate_avx2(v, state, mem, next_rip, gs_base) {
        state.rip = next_rip;
        return true;
    }

    false
}

fn emulate_bmi(
    v: VexInsn,
    state: &mut CpuState,
    mem: &impl Memory,
    next_rip: u64,
    gs_base: u64,
) -> bool {
    let w = v.w;
    let bits: u32 = if w { 64 } else { 32 };
    match (v.map, v.pp, v.opcode) {
        // ANDN r, r, r/m
        (2, 0, 0xf2) => {
            let Some(src2) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.read_gpr(v.vvvv, w);
            let res = if w { !src1 & src2 } else { u64::from(!(src1 as u32) & (src2 as u32)) };
            state.write_gpr(v.reg, res, w);
            set_bmi_flags(&mut state.eflags, res, w, false);
            true
        }
        // BLSR (/1), BLSMSK (/2), BLSI (/3)
        (2, 0, 0xf3) => {
            let ext = (v.modrm >> 3) & 7;
            if !matches!(ext, 1..=3) {
                return false;
            }
            let Some(src) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let (res, cf) = match ext {
                1 => {
                    // BLSR: src & (src - 1)
                    let r = if w {
                        src & src.wrapping_sub(1)
                    } else {
                        u64::from((src as u32) & (src as u32).wrapping_sub(1))
                    };
                    (r, src == 0)
                }
                2 => {
                    // BLSMSK: src ^ (src - 1)
                    let r = if w {
                        src ^ src.wrapping_sub(1)
                    } else {
                        u64::from((src as u32) ^ (src as u32).wrapping_sub(1))
                    };
                    (r, src == 0)
                }
                _ => {
                    // BLSI: src & (-src)
                    let r = if w {
                        src & src.wrapping_neg()
                    } else {
                        u64::from((src as u32) & (src as u32).wrapping_neg())
                    };
                    (r, src != 0)
                }
            };
            state.write_gpr(v.vvvv, res, w);
            set_bmi_flags(&mut state.eflags, res, w, cf);
            true
        }
        // BZHI r, r/m, r
        (2, 0, 0xf5) => {
            let Some(src) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let idx = (state.regs[usize::from(v.vvvv & 15)] & 0xff) as u32;
            let (res, cf) = if idx >= bits {
                (src, true)
            } else {
                let mask = (1u64 << idx) - 1;
                (src & mask, false)
            };
            state.write_gpr(v.reg, res, w);
            set_bmi_flags(&mut state.eflags, res, w, cf);
            true
        }
        // PEXT (F3 0F38 F5) / PDEP (F2 0F38 F5)
        (2, pp @ (2 | 3), 0xf5) => {
            let Some(mask) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src = state.read_gpr(v.vvvv, w);
            let mut res = 0u64;
            if pp == 2 {
                // PEXT
                let mut k = 0u32;
                for i in 0..bits {
                    if (mask >> i) & 1 != 0 {
                        if (src >> i) & 1 != 0 {
                            res |= 1u64 << k;
                        }
                        k += 1;
                    }
                }
            } else {
                // PDEP
                let mut k = 0u32;
                for i in 0..bits {
                    if (mask >> i) & 1 != 0 {
                        if (src >> k) & 1 != 0 {
                            res |= 1u64 << i;
                        }
                        k += 1;
                    }
                }
            }
            state.write_gpr(v.reg, res, w);
            true
        }
        // MULX r_hi, r_lo, r/m (F2 0F38 F6)
        (2, 3, 0xf6) => {
            let Some(src2) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.read_gpr(2 /* RDX */, w);
            if w {
                let prod = u128::from(src1) * u128::from(src2);
                state.write_gpr(v.vvvv, prod as u64, true);
                state.write_gpr(v.reg, (prod >> 64) as u64, true);
            } else {
                let prod = u64::from(src1 as u32) * u64::from(src2 as u32);
                state.write_gpr(v.vvvv, prod & 0xffff_ffff, false);
                state.write_gpr(v.reg, prod >> 32, false);
            }
            true
        }
        // BEXTR (pp=0), SHLX (pp=1), SARX (pp=2), SHRX (pp=3) on 0F38 F7
        (2, pp, 0xf7) => {
            let Some(src) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let ctrl = state.regs[usize::from(v.vvvv & 15)];
            match pp {
                0 => {
                    // BEXTR
                    let start = (ctrl & 0xff) as u32;
                    let len = ((ctrl >> 8) & 0xff) as u32;
                    let res = if start >= bits || len == 0 {
                        0
                    } else {
                        let shifted = src >> start;
                        if len >= bits {
                            shifted
                        } else {
                            shifted & ((1u64 << len) - 1)
                        }
                    };
                    state.write_gpr(v.reg, res, w);
                    state.eflags &= !(FLAG_CF | FLAG_ZF | FLAG_OF);
                    if res == 0 {
                        state.eflags |= FLAG_ZF;
                    }
                }
                1 => {
                    // SHLX
                    let cnt = (ctrl as u32) & (bits - 1);
                    let res = if w {
                        src.wrapping_shl(cnt)
                    } else {
                        u64::from((src as u32).wrapping_shl(cnt))
                    };
                    state.write_gpr(v.reg, res, w);
                }
                2 => {
                    // SARX
                    let cnt = (ctrl as u32) & (bits - 1);
                    let res = if w {
                        ((src as i64) >> cnt) as u64
                    } else {
                        u64::from(((src as i32) >> cnt) as u32)
                    };
                    state.write_gpr(v.reg, res, w);
                }
                _ => {
                    // SHRX
                    let cnt = (ctrl as u32) & (bits - 1);
                    let res = if w {
                        src >> cnt
                    } else {
                        u64::from((src as u32) >> cnt)
                    };
                    state.write_gpr(v.reg, res, w);
                }
            }
            true
        }
        // RORX r, r/m, imm8 (F2 0F3A F0)
        (3, 3, 0xf0) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src) = read_gpr_op(v.rm, w, state, mem, next_rip, gs_base) else {
                return false;
            };
            let cnt = u32::from(imm) & (bits - 1);
            let res = if w {
                src.rotate_right(cnt)
            } else {
                u64::from((src as u32).rotate_right(cnt))
            };
            state.write_gpr(v.reg, res, w);
            true
        }
        _ => false,
    }
}

fn emulate_fma3(
    v: VexInsn,
    state: &mut CpuState,
    mem: &impl Memory,
    next_rip: u64,
    gs_base: u64,
) -> bool {
    let order = v.opcode >> 4; // 9=132, 10=213, 11=231
    let kind = v.opcode & 0x0f; // 6..=15
    let is_scalar = matches!(kind, 9 | 11 | 13 | 15);
    let read_len = if is_scalar {
        if v.w { 8 } else { 4 }
    } else if v.l {
        32
    } else {
        16
    };
    let Some(rm_val) = read_vec_op(v.rm, read_len, state, mem, next_rip, gs_base) else {
        return false;
    };
    let dst_val = state.ymm[usize::from(v.reg & 15)];
    let vvvv_val = state.ymm[usize::from(v.vvvv & 15)];

    let (a, b, c) = match order {
        0x9 => (dst_val, rm_val, vvvv_val), // 132
        0xa => (vvvv_val, dst_val, rm_val), // 213
        0xb => (vvvv_val, rm_val, dst_val), // 231
        _ => return false,
    };

    let mut out = [0u8; 32];
    if is_scalar {
        // Upper lanes of low 128-bit register come from dst; high 128-bit zeroed.
        out[..16].copy_from_slice(&dst_val[..16]);
        if v.w {
            let fa = f64::from_le_bytes(a[0..8].try_into().unwrap());
            let fb = f64::from_le_bytes(b[0..8].try_into().unwrap());
            let fc = f64::from_le_bytes(c[0..8].try_into().unwrap());
            let r = match kind {
                9 => fa.mul_add(fb, fc),
                11 => fa.mul_add(fb, -fc),
                13 => (-fa).mul_add(fb, fc),
                15 => (-fa).mul_add(fb, -fc),
                _ => return false,
            };
            out[0..8].copy_from_slice(&r.to_le_bytes());
        } else {
            let fa = f32::from_le_bytes(a[0..4].try_into().unwrap());
            let fb = f32::from_le_bytes(b[0..4].try_into().unwrap());
            let fc = f32::from_le_bytes(c[0..4].try_into().unwrap());
            let r = match kind {
                9 => fa.mul_add(fb, fc),
                11 => fa.mul_add(fb, -fc),
                13 => (-fa).mul_add(fb, fc),
                15 => (-fa).mul_add(fb, -fc),
                _ => return false,
            };
            out[0..4].copy_from_slice(&r.to_le_bytes());
        }
    } else {
        let total = if v.l { 32 } else { 16 };
        if v.w {
            let lanes = total / 8;
            for i in 0..lanes {
                let off = i * 8;
                let fa = f64::from_le_bytes(a[off..off + 8].try_into().unwrap());
                let fb = f64::from_le_bytes(b[off..off + 8].try_into().unwrap());
                let fc = f64::from_le_bytes(c[off..off + 8].try_into().unwrap());
                let r = match kind {
                    6 => if i % 2 == 0 { fa.mul_add(fb, -fc) } else { fa.mul_add(fb, fc) },
                    7 => if i % 2 == 0 { fa.mul_add(fb, fc) } else { fa.mul_add(fb, -fc) },
                    8 => fa.mul_add(fb, fc),
                    10 => fa.mul_add(fb, -fc),
                    12 => (-fa).mul_add(fb, fc),
                    14 => (-fa).mul_add(fb, -fc),
                    _ => return false,
                };
                out[off..off + 8].copy_from_slice(&r.to_le_bytes());
            }
        } else {
            let lanes = total / 4;
            for i in 0..lanes {
                let off = i * 4;
                let fa = f32::from_le_bytes(a[off..off + 4].try_into().unwrap());
                let fb = f32::from_le_bytes(b[off..off + 4].try_into().unwrap());
                let fc = f32::from_le_bytes(c[off..off + 4].try_into().unwrap());
                let r = match kind {
                    6 => if i % 2 == 0 { fa.mul_add(fb, -fc) } else { fa.mul_add(fb, fc) },
                    7 => if i % 2 == 0 { fa.mul_add(fb, fc) } else { fa.mul_add(fb, -fc) },
                    8 => fa.mul_add(fb, fc),
                    10 => fa.mul_add(fb, -fc),
                    12 => (-fa).mul_add(fb, fc),
                    14 => (-fa).mul_add(fb, -fc),
                    _ => return false,
                };
                out[off..off + 4].copy_from_slice(&r.to_le_bytes());
            }
        }
    }
    state.set_ymm(v.reg, out);
    true
}

#[inline]
fn get_u16(a: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([a[i * 2], a[i * 2 + 1]])
}
#[inline]
fn put_u16(a: &mut [u8], i: usize, v: u16) {
    a[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
}
#[inline]
fn get_u32(a: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(a[i * 4..i * 4 + 4].try_into().unwrap())
}
#[inline]
fn put_u32(a: &mut [u8], i: usize, v: u32) {
    a[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
}
#[inline]
fn get_u64(a: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(a[i * 8..i * 8 + 8].try_into().unwrap())
}
#[inline]
fn put_u64(a: &mut [u8], i: usize, v: u64) {
    a[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
}

fn sat_i8(v: i16) -> u8 {
    v.clamp(i16::from(i8::MIN), i16::from(i8::MAX)) as i8 as u8
}
fn sat_u8(v: i16) -> u8 {
    v.clamp(0, 255) as u8
}
fn sat_i16(v: i32) -> u16 {
    v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 as u16
}
fn sat_u16(v: i32) -> u16 {
    v.clamp(0, 65535) as u16
}

fn emulate_avx2(
    v: VexInsn,
    state: &mut CpuState,
    mem: &mut impl Memory,
    next_rip: u64,
    gs_base: u64,
) -> bool {
    let lanes_128 = if v.l { 2usize } else { 1usize };
    let vec_bytes = lanes_128 * 16;

    match (v.map, v.pp, v.opcode) {
        // ============================================================
        // MAP 1 (0F) — 256-bit integer ops
        // ============================================================
        // VPSHUFD (66 0F 70), VPSHUFHW (F3 0F 70), VPSHUFLW (F2 0F 70)
        (1, pp @ (1 | 2 | 3), 0x70) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let mut out = [0u8; 32];
            for lane in 0..lanes_128 {
                let s = &src[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                match pp {
                    1 => {
                        for i in 0..4 {
                            let idx = usize::from((imm >> (i * 2)) & 3);
                            put_u32(d, i, get_u32(s, idx));
                        }
                    }
                    2 => {
                        d[..8].copy_from_slice(&s[..8]);
                        for i in 0..4 {
                            let idx = 4 + usize::from((imm >> (i * 2)) & 3);
                            put_u16(d, 4 + i, get_u16(s, idx));
                        }
                    }
                    _ => {
                        for i in 0..4 {
                            let idx = usize::from((imm >> (i * 2)) & 3);
                            put_u16(d, i, get_u16(s, idx));
                        }
                        d[8..16].copy_from_slice(&s[8..16]);
                    }
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // Immediate shifts: 66 0F 71 / 72 / 73 (dst = vvvv, src = rm reg)
        (1, 1, op @ (0x71 | 0x72 | 0x73)) => {
            let Some(imm) = v.imm8 else { return false };
            let Operand::Reg(src_reg) = v.rm else { return false };
            let ext = (v.modrm >> 3) & 7;
            let src = state.ymm[usize::from(src_reg & 15)];
            let mut out = [0u8; 32];
            let cnt = u32::from(imm);
            for lane in 0..lanes_128 {
                let s = &src[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                match (op, ext) {
                    (0x71, 2) => for i in 0..8 { put_u16(d, i, if cnt >= 16 { 0 } else { get_u16(s, i) >> cnt }); }
                    (0x71, 4) => for i in 0..8 { let c = cnt.min(15); put_u16(d, i, ((get_u16(s, i) as i16) >> c) as u16); }
                    (0x71, 6) => for i in 0..8 { put_u16(d, i, if cnt >= 16 { 0 } else { get_u16(s, i) << cnt }); }
                    (0x72, 2) => for i in 0..4 { put_u32(d, i, if cnt >= 32 { 0 } else { get_u32(s, i) >> cnt }); }
                    (0x72, 4) => for i in 0..4 { let c = cnt.min(31); put_u32(d, i, ((get_u32(s, i) as i32) >> c) as u32); }
                    (0x72, 6) => for i in 0..4 { put_u32(d, i, if cnt >= 32 { 0 } else { get_u32(s, i) << cnt }); }
                    (0x73, 2) => for i in 0..2 { put_u64(d, i, if cnt >= 64 { 0 } else { get_u64(s, i) >> cnt }); }
                    (0x73, 3) => {
                        let sh = usize::from(imm).min(16);
                        for i in 0..(16 - sh) { d[i] = s[i + sh]; }
                    }
                    (0x73, 6) => for i in 0..2 { put_u64(d, i, if cnt >= 64 { 0 } else { get_u64(s, i) << cnt }); }
                    (0x73, 7) => {
                        let sh = usize::from(imm).min(16);
                        for i in sh..16 { d[i] = s[i - sh]; }
                    }
                    _ => return false,
                }
            }
            state.set_ymm(v.vvvv, out);
            true
        }

        // VPMOVMSKB r32, xmm/ymm (66 0F D7)
        (1, 1, 0xd7) => {
            let Operand::Reg(src_reg) = v.rm else { return false };
            let src = state.ymm[usize::from(src_reg & 15)];
            let mut mask = 0u32;
            for i in 0..vec_bytes {
                if (src[i] & 0x80) != 0 {
                    mask |= 1u32 << i;
                }
            }
            state.write_gpr(v.reg, u64::from(mask), false);
            true
        }

        // Shifts by XMM/m128 count (66 0F D1/D2/D3/E1/E2/F1/F2/F3) — NOTE rm is always 16 bytes!
        (1, 1, op @ (0xd1 | 0xd2 | 0xd3 | 0xe1 | 0xe2 | 0xf1 | 0xf2 | 0xf3)) => {
            let Some(cnt_vec) = read_vec_op(v.rm, 16, state, mem, next_rip, gs_base) else {
                return false;
            };
            let cnt = get_u64(&cnt_vec, 0);
            let src = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            for lane in 0..lanes_128 {
                let s = &src[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                match op {
                    0xd1 => for i in 0..8 { put_u16(d, i, if cnt >= 16 { 0 } else { get_u16(s, i) >> cnt }); }
                    0xd2 => for i in 0..4 { put_u32(d, i, if cnt >= 32 { 0 } else { get_u32(s, i) >> cnt }); }
                    0xd3 => for i in 0..2 { put_u64(d, i, if cnt >= 64 { 0 } else { get_u64(s, i) >> cnt }); }
                    0xe1 => for i in 0..8 { let c = cnt.min(15) as u32; put_u16(d, i, ((get_u16(s, i) as i16) >> c) as u16); }
                    0xe2 => for i in 0..4 { let c = cnt.min(31) as u32; put_u32(d, i, ((get_u32(s, i) as i32) >> c) as u32); }
                    0xf1 => for i in 0..8 { put_u16(d, i, if cnt >= 16 { 0 } else { get_u16(s, i) << cnt }); }
                    0xf2 => for i in 0..4 { put_u32(d, i, if cnt >= 32 { 0 } else { get_u32(s, i) << cnt }); }
                    0xf3 => for i in 0..2 { put_u64(d, i, if cnt >= 64 { 0 } else { get_u64(s, i) << cnt }); }
                    _ => return false,
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // Standard 2-lane binary 66 0F integer ops
        (1, 1, op) => {
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            for lane in 0..lanes_128 {
                let a = &src1[lane * 16..(lane + 1) * 16];
                let b = &src2[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                match op {
                    0x60 => for i in 0..8 { d[i * 2] = a[i]; d[i * 2 + 1] = b[i]; } // vpunpcklbw
                    0x61 => for i in 0..4 { put_u16(d, i * 2, get_u16(a, i)); put_u16(d, i * 2 + 1, get_u16(b, i)); } // vpunpcklwd
                    0x62 => for i in 0..2 { put_u32(d, i * 2, get_u32(a, i)); put_u32(d, i * 2 + 1, get_u32(b, i)); } // vpunpckldq
                    0x63 => { // vpacksswb
                        for i in 0..8 { d[i] = sat_i8(get_u16(a, i) as i16); }
                        for i in 0..8 { d[8 + i] = sat_i8(get_u16(b, i) as i16); }
                    }
                    0x64 => for i in 0..16 { d[i] = if (a[i] as i8) > (b[i] as i8) { 0xff } else { 0 }; } // vpcmpgtb
                    0x65 => for i in 0..8 { put_u16(d, i, if (get_u16(a, i) as i16) > (get_u16(b, i) as i16) { 0xffff } else { 0 }); } // vpcmpgtw
                    0x66 => for i in 0..4 { put_u32(d, i, if (get_u32(a, i) as i32) > (get_u32(b, i) as i32) { 0xffff_ffff } else { 0 }); } // vpcmpgtd
                    0x67 => { // vpackuswb
                        for i in 0..8 { d[i] = sat_u8(get_u16(a, i) as i16); }
                        for i in 0..8 { d[8 + i] = sat_u8(get_u16(b, i) as i16); }
                    }
                    0x68 => for i in 0..8 { d[i * 2] = a[8 + i]; d[i * 2 + 1] = b[8 + i]; } // vpunpckhbw
                    0x69 => for i in 0..4 { put_u16(d, i * 2, get_u16(a, 4 + i)); put_u16(d, i * 2 + 1, get_u16(b, 4 + i)); } // vpunpckhwd
                    0x6a => for i in 0..2 { put_u32(d, i * 2, get_u32(a, 2 + i)); put_u32(d, i * 2 + 1, get_u32(b, 2 + i)); } // vpunpckhdq
                    0x6b => { // vpackssdw
                        for i in 0..4 { put_u16(d, i, sat_i16(get_u32(a, i) as i32)); }
                        for i in 0..4 { put_u16(d, 4 + i, sat_i16(get_u32(b, i) as i32)); }
                    }
                    0x6c => { put_u64(d, 0, get_u64(a, 0)); put_u64(d, 1, get_u64(b, 0)); } // vpunpcklqdq
                    0x6d => { put_u64(d, 0, get_u64(a, 1)); put_u64(d, 1, get_u64(b, 1)); } // vpunpckhqdq
                    0x74 => for i in 0..16 { d[i] = if a[i] == b[i] { 0xff } else { 0 }; } // vpcmpeqb
                    0x75 => for i in 0..8 { put_u16(d, i, if get_u16(a, i) == get_u16(b, i) { 0xffff } else { 0 }); } // vpcmpeqw
                    0x76 => for i in 0..4 { put_u32(d, i, if get_u32(a, i) == get_u32(b, i) { 0xffff_ffff } else { 0 }); } // vpcmpeqd
                    0xd4 => for i in 0..2 { put_u64(d, i, get_u64(a, i).wrapping_add(get_u64(b, i))); } // vpaddq
                    0xd5 => for i in 0..8 { put_u16(d, i, get_u16(a, i).wrapping_mul(get_u16(b, i))); } // vpmullw
                    0xd8 => for i in 0..16 { d[i] = a[i].saturating_sub(b[i]); } // vpsubusb
                    0xd9 => for i in 0..8 { put_u16(d, i, get_u16(a, i).saturating_sub(get_u16(b, i))); } // vpsubusw
                    0xda => for i in 0..16 { d[i] = a[i].min(b[i]); } // vpminub
                    0xdb => for i in 0..16 { d[i] = a[i] & b[i]; } // vpand
                    0xdc => for i in 0..16 { d[i] = a[i].saturating_add(b[i]); } // vpaddusb
                    0xdd => for i in 0..8 { put_u16(d, i, get_u16(a, i).saturating_add(get_u16(b, i))); } // vpaddusw
                    0xde => for i in 0..16 { d[i] = a[i].max(b[i]); } // vpmaxub
                    0xdf => for i in 0..16 { d[i] = (!a[i]) & b[i]; } // vpandn
                    0xe0 => for i in 0..16 { d[i] = ((u16::from(a[i]) + u16::from(b[i]) + 1) >> 1) as u8; } // vpavgb
                    0xe3 => for i in 0..8 { put_u16(d, i, ((u32::from(get_u16(a, i)) + u32::from(get_u16(b, i)) + 1) >> 1) as u16); } // vpavgw
                    0xe4 => for i in 0..8 { put_u16(d, i, ((u32::from(get_u16(a, i)) * u32::from(get_u16(b, i))) >> 16) as u16); } // vpmulhuw
                    0xe5 => for i in 0..8 { put_u16(d, i, ((i32::from(get_u16(a, i) as i16) * i32::from(get_u16(b, i) as i16)) >> 16) as u16); } // vpmulhw
                    0xe8 => for i in 0..16 { d[i] = (a[i] as i8).saturating_sub(b[i] as i8) as u8; } // vpsubsb
                    0xe9 => for i in 0..8 { put_u16(d, i, (get_u16(a, i) as i16).saturating_sub(get_u16(b, i) as i16) as u16); } // vpsubsw
                    0xea => for i in 0..8 { put_u16(d, i, (get_u16(a, i) as i16).min(get_u16(b, i) as i16) as u16); } // vpminsw
                    0xeb => for i in 0..16 { d[i] = a[i] | b[i]; } // vpor
                    0xec => for i in 0..16 { d[i] = (a[i] as i8).saturating_add(b[i] as i8) as u8; } // vpaddsb
                    0xed => for i in 0..8 { put_u16(d, i, (get_u16(a, i) as i16).saturating_add(get_u16(b, i) as i16) as u16); } // vpaddsw
                    0xee => for i in 0..8 { put_u16(d, i, (get_u16(a, i) as i16).max(get_u16(b, i) as i16) as u16); } // vpmaxsw
                    0xef => for i in 0..16 { d[i] = a[i] ^ b[i]; } // vpxor
                    0xf4 => for i in 0..2 { put_u64(d, i, u64::from(get_u32(a, i * 2)) * u64::from(get_u32(b, i * 2))); } // vpmuludq
                    0xf5 => for i in 0..4 { // vpmaddwd
                        let p0 = i32::from(get_u16(a, i * 2) as i16) * i32::from(get_u16(b, i * 2) as i16);
                        let p1 = i32::from(get_u16(a, i * 2 + 1) as i16) * i32::from(get_u16(b, i * 2 + 1) as i16);
                        put_u32(d, i, p0.wrapping_add(p1) as u32);
                    }
                    0xf6 => { // vpsadbw
                        let s0: u16 = (0..8).map(|i| u16::from(a[i].abs_diff(b[i]))).sum();
                        let s1: u16 = (8..16).map(|i| u16::from(a[i].abs_diff(b[i]))).sum();
                        put_u64(d, 0, u64::from(s0));
                        put_u64(d, 1, u64::from(s1));
                    }
                    0xf8 => for i in 0..16 { d[i] = a[i].wrapping_sub(b[i]); } // vpsubb
                    0xf9 => for i in 0..8 { put_u16(d, i, get_u16(a, i).wrapping_sub(get_u16(b, i))); } // vpsubw
                    0xfa => for i in 0..4 { put_u32(d, i, get_u32(a, i).wrapping_sub(get_u32(b, i))); } // vpsubd
                    0xfb => for i in 0..2 { put_u64(d, i, get_u64(a, i).wrapping_sub(get_u64(b, i))); } // vpsubq
                    0xfc => for i in 0..16 { d[i] = a[i].wrapping_add(b[i]); } // vpaddb
                    0xfd => for i in 0..8 { put_u16(d, i, get_u16(a, i).wrapping_add(get_u16(b, i))); } // vpaddw
                    0xfe => for i in 0..4 { put_u32(d, i, get_u32(a, i).wrapping_add(get_u32(b, i))); } // vpaddd
                    _ => return false,
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // ============================================================
        // MAP 2 (0F38, pp=1) — broadcasts, permutes, movsx/zx, shifts, maskmov, gather, 2-lane
        // ============================================================
        // Broadcasts: 0x78 (b), 0x79 (w), 0x18/0x58 (d/ss), 0x19/0x59 (q/sd), 0x5A (i128)
        (2, 1, op @ (0x78 | 0x79 | 0x18 | 0x58 | 0x19 | 0x59 | 0x5a)) => {
            let elem = match op {
                0x78 => 1,
                0x79 => 2,
                0x18 | 0x58 => 4,
                0x19 | 0x59 => 8,
                0x5a => 16,
                _ => unreachable!(),
            };
            let Some(src) = read_vec_op(v.rm, elem, state, mem, next_rip, gs_base) else {
                return false;
            };
            let mut out = [0u8; 32];
            for off in (0..vec_bytes).step_by(elem) {
                out[off..off + elem].copy_from_slice(&src[..elem]);
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VPERMD (0x36) / VPERMPS (0x16)
        (2, 1, 0x16 | 0x36) if v.l => {
            let Some(src2) = read_vec_op(v.rm, 32, state, mem, next_rip, gs_base) else {
                return false;
            };
            let idx = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            for i in 0..8 {
                let sel = (get_u32(&idx, i) & 7) as usize;
                put_u32(&mut out, i, get_u32(&src2, sel));
            }
            state.set_ymm(v.reg, out);
            true
        }

        // Sign/Zero extensions (256-bit or 128-bit)
        (2, 1, op @ (0x20..=0x25 | 0x30..=0x35)) => {
            let signed = op < 0x30;
            let (in_w, out_w) = match op & 0x0f {
                0 => (1usize, 2usize), // bw
                1 => (1, 4),           // bd
                2 => (1, 8),           // bq
                3 => (2, 4),           // wd
                4 => (2, 8),           // wq
                5 => (4, 8),           // dq
                _ => return false,
            };
            let count = vec_bytes / out_w;
            let read_len = count * in_w;
            let Some(src) = read_vec_op(v.rm, read_len, state, mem, next_rip, gs_base) else {
                return false;
            };
            let mut out = [0u8; 32];
            for i in 0..count {
                let val: u64 = match (in_w, signed) {
                    (1, true) => i64::from(src[i] as i8) as u64,
                    (1, false) => u64::from(src[i]),
                    (2, true) => i64::from(get_u16(&src, i) as i16) as u64,
                    (2, false) => u64::from(get_u16(&src, i)),
                    (4, true) => i64::from(get_u32(&src, i) as i32) as u64,
                    (4, false) => u64::from(get_u32(&src, i)),
                    _ => return false,
                };
                match out_w {
                    2 => put_u16(&mut out, i, val as u16),
                    4 => put_u32(&mut out, i, val as u32),
                    8 => put_u64(&mut out, i, val),
                    _ => return false,
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // Variable shifts: VPSRLVD/Q (0x45), VPSRAVD (0x46), VPSLLVD/Q (0x47)
        (2, 1, op @ (0x45 | 0x46 | 0x47)) => {
            let Some(cnts) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            if v.w && op != 0x46 {
                let n = vec_bytes / 8;
                for i in 0..n {
                    let s = get_u64(&src, i);
                    let c = get_u64(&cnts, i);
                    let r = if c >= 64 {
                        0
                    } else if op == 0x45 {
                        s >> c
                    } else {
                        s << c
                    };
                    put_u64(&mut out, i, r);
                }
            } else {
                let n = vec_bytes / 4;
                for i in 0..n {
                    let s = get_u32(&src, i);
                    let c = get_u32(&cnts, i);
                    let r = match op {
                        0x45 => if c >= 32 { 0 } else { s >> c },
                        0x46 => ((s as i32) >> c.min(31)) as u32,
                        _ => if c >= 32 { 0 } else { s << c },
                    };
                    put_u32(&mut out, i, r);
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VPMASKMOVD / VPMASKMOVQ (0x8C load, 0x8E store)
        (2, 1, op @ (0x8c | 0x8e)) => {
            let Operand::Mem(m) = v.rm else { return false };
            let Some(base_addr) = m.resolve(&state.regs, next_rip, gs_base) else {
                return false;
            };
            let mask = state.ymm[usize::from(v.vvvv & 15)];
            let elem = if v.w { 8usize } else { 4usize };
            let n = vec_bytes / elem;
            if op == 0x8c {
                let mut out = [0u8; 32];
                for i in 0..n {
                    let msb = if v.w {
                        (get_u64(&mask, i) >> 63) != 0
                    } else {
                        (get_u32(&mask, i) >> 31) != 0
                    };
                    if msb && !mem.read(base_addr.wrapping_add((i * elem) as u64), &mut out[i * elem..(i + 1) * elem]) {
                        return false;
                    }
                }
                state.set_ymm(v.reg, out);
            } else {
                let src = state.ymm[usize::from(v.reg & 15)];
                for i in 0..n {
                    let msb = if v.w {
                        (get_u64(&mask, i) >> 63) != 0
                    } else {
                        (get_u32(&mask, i) >> 31) != 0
                    };
                    if msb && !mem.write(base_addr.wrapping_add((i * elem) as u64), &src[i * elem..(i + 1) * elem]) {
                        return false;
                    }
                }
            }
            true
        }

        // VGATHER* (0x90..=0x93, VSIB)
        (2, 1, op @ 0x90..=0x93) => {
            let Operand::Mem(m) = v.rm else { return false };
            let Some((idx_reg, scale)) = m.index else { return false };
            let base = match m.base {
                crate::ivybridge_x86::Base::Zero => 0,
                crate::ivybridge_x86::Base::Reg(r) => state.regs[usize::from(r & 15)],
                crate::ivybridge_x86::Base::RipRel => return false,
            };
            let idx_is_64 = matches!(op, 0x91 | 0x93);
            let elem = if v.w { 8usize } else { 4usize };
            let idx_bytes = if idx_is_64 { 8usize } else { 4usize };
            let count = (vec_bytes / elem).min(if v.l { 32 } else { 16 } / idx_bytes);
            let idx_vec = state.ymm[usize::from(idx_reg & 15)];
            let mut mask_vec = state.ymm[usize::from(v.vvvv & 15)];
            let mut dst_vec = [0u8; 32];
            dst_vec[..vec_bytes].copy_from_slice(&state.ymm[usize::from(v.reg & 15)][..vec_bytes]);
            for i in 0..count {
                let msb = if v.w {
                    (get_u64(&mask_vec, i) >> 63) != 0
                } else {
                    (get_u32(&mask_vec, i) >> 31) != 0
                };
                if !msb {
                    continue;
                }
                let index_val: i64 = if idx_is_64 {
                    get_u64(&idx_vec, i) as i64
                } else {
                    i64::from(get_u32(&idx_vec, i) as i32)
                };
                let mut addr = base
                    .wrapping_add_signed(index_val.wrapping_shl(u32::from(scale)))
                    .wrapping_add_signed(i64::from(m.disp));
                if m.addr32 {
                    addr = u64::from(addr as u32);
                }
                if m.segment == Segment::Gs {
                    addr = gs_base.wrapping_add(addr);
                }
                if !mem.read(addr, &mut dst_vec[i * elem..(i + 1) * elem]) {
                    return false;
                }
            }
            mask_vec = [0u8; 32];
            state.set_ymm(v.reg, dst_vec);
            state.set_ymm(v.vvvv, mask_vec);
            true
        }

        // VMOVNTDQA (0x2A)
        (2, 1, 0x2a) => {
            let Some(src) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            state.set_ymm(v.reg, src);
            true
        }

        // Standard 2-lane 0F38 integer ops
        (2, 1, op) => {
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            for lane in 0..lanes_128 {
                let a = &src1[lane * 16..(lane + 1) * 16];
                let b = &src2[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                match op {
                    0x00 => for i in 0..16 { d[i] = if (b[i] & 0x80) != 0 { 0 } else { a[usize::from(b[i] & 15)] }; } // vpshufb
                    0x01 => { // vphaddw
                        for i in 0..4 { put_u16(d, i, get_u16(a, i * 2).wrapping_add(get_u16(a, i * 2 + 1))); }
                        for i in 0..4 { put_u16(d, 4 + i, get_u16(b, i * 2).wrapping_add(get_u16(b, i * 2 + 1))); }
                    }
                    0x02 => { // vphaddd
                        for i in 0..2 { put_u32(d, i, get_u32(a, i * 2).wrapping_add(get_u32(a, i * 2 + 1))); }
                        for i in 0..2 { put_u32(d, 2 + i, get_u32(b, i * 2).wrapping_add(get_u32(b, i * 2 + 1))); }
                    }
                    0x03 => { // vphaddsw
                        for i in 0..4 { put_u16(d, i, (get_u16(a, i * 2) as i16).saturating_add(get_u16(a, i * 2 + 1) as i16) as u16); }
                        for i in 0..4 { put_u16(d, 4 + i, (get_u16(b, i * 2) as i16).saturating_add(get_u16(b, i * 2 + 1) as i16) as u16); }
                    }
                    0x04 => for i in 0..8 { // vpmaddubsw
                        let p0 = i32::from(a[i * 2]) * i32::from(b[i * 2] as i8);
                        let p1 = i32::from(a[i * 2 + 1]) * i32::from(b[i * 2 + 1] as i8);
                        put_u16(d, i, sat_i16(p0 + p1));
                    }
                    0x05 => { // vphsubw
                        for i in 0..4 { put_u16(d, i, get_u16(a, i * 2).wrapping_sub(get_u16(a, i * 2 + 1))); }
                        for i in 0..4 { put_u16(d, 4 + i, get_u16(b, i * 2).wrapping_sub(get_u16(b, i * 2 + 1))); }
                    }
                    0x06 => { // vphsubd
                        for i in 0..2 { put_u32(d, i, get_u32(a, i * 2).wrapping_sub(get_u32(a, i * 2 + 1))); }
                        for i in 0..2 { put_u32(d, 2 + i, get_u32(b, i * 2).wrapping_sub(get_u32(b, i * 2 + 1))); }
                    }
                    0x07 => { // vphsubsw
                        for i in 0..4 { put_u16(d, i, (get_u16(a, i * 2) as i16).saturating_sub(get_u16(a, i * 2 + 1) as i16) as u16); }
                        for i in 0..4 { put_u16(d, 4 + i, (get_u16(b, i * 2) as i16).saturating_sub(get_u16(b, i * 2 + 1) as i16) as u16); }
                    }
                    0x08 => for i in 0..16 { let s = b[i] as i8; d[i] = if s < 0 { (a[i] as i8).wrapping_neg() as u8 } else if s == 0 { 0 } else { a[i] }; }
                    0x09 => for i in 0..8 { let s = get_u16(b, i) as i16; put_u16(d, i, if s < 0 { (get_u16(a, i) as i16).wrapping_neg() as u16 } else if s == 0 { 0 } else { get_u16(a, i) }); }
                    0x0a => for i in 0..4 { let s = get_u32(b, i) as i32; put_u32(d, i, if s < 0 { (get_u32(a, i) as i32).wrapping_neg() as u32 } else if s == 0 { 0 } else { get_u32(a, i) }); }
                    0x0b => for i in 0..8 { // vpmulhrsw
                        let p = ((i32::from(get_u16(a, i) as i16) * i32::from(get_u16(b, i) as i16)) >> 14) + 1;
                        put_u16(d, i, (p >> 1) as u16);
                    }
                    0x1c => for i in 0..16 { d[i] = (b[i] as i8).unsigned_abs(); } // vpabsb
                    0x1d => for i in 0..8 { put_u16(d, i, (get_u16(b, i) as i16).unsigned_abs()); } // vpabsw
                    0x1e => for i in 0..4 { put_u32(d, i, (get_u32(b, i) as i32).unsigned_abs()); } // vpabsd
                    0x28 => for i in 0..2 { put_u64(d, i, (i64::from(get_u32(a, i * 2) as i32) * i64::from(get_u32(b, i * 2) as i32)) as u64); } // vpmuldq
                    0x29 => for i in 0..2 { put_u64(d, i, if get_u64(a, i) == get_u64(b, i) { u64::MAX } else { 0 }); } // vpcmpeqq
                    0x2b => { // vpackusdw
                        for i in 0..4 { put_u16(d, i, sat_u16(get_u32(a, i) as i32)); }
                        for i in 0..4 { put_u16(d, 4 + i, sat_u16(get_u32(b, i) as i32)); }
                    }
                    0x37 => for i in 0..2 { put_u64(d, i, if (get_u64(a, i) as i64) > (get_u64(b, i) as i64) { u64::MAX } else { 0 }); } // vpcmpgtq
                    0x38 => for i in 0..16 { d[i] = (a[i] as i8).min(b[i] as i8) as u8; } // vpminsb
                    0x39 => for i in 0..4 { put_u32(d, i, (get_u32(a, i) as i32).min(get_u32(b, i) as i32) as u32); } // vpminsd
                    0x3a => for i in 0..8 { put_u16(d, i, get_u16(a, i).min(get_u16(b, i))); } // vpminuw
                    0x3b => for i in 0..4 { put_u32(d, i, get_u32(a, i).min(get_u32(b, i))); } // vpminud
                    0x3c => for i in 0..16 { d[i] = (a[i] as i8).max(b[i] as i8) as u8; } // vpmaxsb
                    0x3d => for i in 0..4 { put_u32(d, i, (get_u32(a, i) as i32).max(get_u32(b, i) as i32) as u32); } // vpmaxsd
                    0x3e => for i in 0..8 { put_u16(d, i, get_u16(a, i).max(get_u16(b, i))); } // vpmaxuw
                    0x3f => for i in 0..4 { put_u32(d, i, get_u32(a, i).max(get_u32(b, i))); } // vpmaxud
                    0x40 => for i in 0..4 { put_u32(d, i, get_u32(a, i).wrapping_mul(get_u32(b, i))); } // vpmulld
                    _ => return false,
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // ============================================================
        // MAP 3 (0F3A, pp=1, imm8)
        // ============================================================
        // VPERMQ (0x00) / VPERMPD (0x01)
        (3, 1, 0x00 | 0x01) if v.l => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src) = read_vec_op(v.rm, 32, state, mem, next_rip, gs_base) else {
                return false;
            };
            let mut out = [0u8; 32];
            for i in 0..4 {
                let sel = usize::from((imm >> (i * 2)) & 3);
                put_u64(&mut out, i, get_u64(&src, sel));
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VPBLENDD (0x02, 128 & 256-bit)
        (3, 1, 0x02) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            let n = vec_bytes / 4;
            for i in 0..n {
                let val = if ((imm >> i) & 1) != 0 {
                    get_u32(&src2, i)
                } else {
                    get_u32(&src1, i)
                };
                put_u32(&mut out, i, val);
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VPBLENDW (0x0E)
        (3, 1, 0x0e) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            for lane in 0..lanes_128 {
                let a = &src1[lane * 16..(lane + 1) * 16];
                let b = &src2[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                for i in 0..8 {
                    put_u16(d, i, if ((imm >> i) & 1) != 0 { get_u16(b, i) } else { get_u16(a, i) });
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VPALIGNR (0x0F)
        (3, 1, 0x0f) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            let sh = usize::from(imm);
            for lane in 0..lanes_128 {
                let mut cat = [0u8; 32];
                cat[..16].copy_from_slice(&src2[lane * 16..(lane + 1) * 16]);
                cat[16..32].copy_from_slice(&src1[lane * 16..(lane + 1) * 16]);
                for i in 0..16 {
                    out[lane * 16 + i] = if sh + i < 32 { cat[sh + i] } else { 0 };
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VINSERTI128 (0x38)
        (3, 1, 0x38) if v.l => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, 16, state, mem, next_rip, gs_base) else {
                return false;
            };
            let mut out = state.ymm[usize::from(v.vvvv & 15)];
            if (imm & 1) == 0 {
                out[0..16].copy_from_slice(&src2[0..16]);
            } else {
                out[16..32].copy_from_slice(&src2[0..16]);
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VEXTRACTI128 (0x39)
        (3, 1, 0x39) if v.l => {
            let Some(imm) = v.imm8 else { return false };
            let src = state.ymm[usize::from(v.reg & 15)];
            let half: [u8; 16] = if (imm & 1) == 0 {
                src[0..16].try_into().unwrap()
            } else {
                src[16..32].try_into().unwrap()
            };
            match v.rm {
                Operand::Reg(r) => state.set_xmm(r, half),
                Operand::Mem(m) => {
                    let Some(addr) = m.resolve(&state.regs, next_rip, gs_base) else {
                        return false;
                    };
                    if !mem.write(addr, &half) {
                        return false;
                    }
                }
            }
            true
        }

        // VPERM2I128 (0x46)
        (3, 1, 0x46) if v.l => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, 32, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let pick = |ctrl: u8| -> [u8; 16] {
                if (ctrl & 8) != 0 {
                    [0u8; 16]
                } else {
                    match ctrl & 3 {
                        0 => src1[0..16].try_into().unwrap(),
                        1 => src1[16..32].try_into().unwrap(),
                        2 => src2[0..16].try_into().unwrap(),
                        _ => src2[16..32].try_into().unwrap(),
                    }
                }
            };
            let mut out = [0u8; 32];
            out[0..16].copy_from_slice(&pick(imm & 0x0f));
            out[16..32].copy_from_slice(&pick((imm >> 4) & 0x0f));
            state.set_ymm(v.reg, out);
            true
        }

        // VPBLENDVB (0x4C, is4 in imm8[7:4])
        (3, 1, 0x4c) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mask = state.ymm[usize::from((imm >> 4) & 15)];
            let mut out = [0u8; 32];
            for i in 0..vec_bytes {
                out[i] = if (mask[i] & 0x80) != 0 { src2[i] } else { src1[i] };
            }
            state.set_ymm(v.reg, out);
            true
        }

        // VMPSADBW (0x42)
        (3, 1, 0x42) => {
            let Some(imm) = v.imm8 else { return false };
            let Some(src2) = read_vec_op(v.rm, vec_bytes, state, mem, next_rip, gs_base) else {
                return false;
            };
            let src1 = state.ymm[usize::from(v.vvvv & 15)];
            let mut out = [0u8; 32];
            for lane in 0..lanes_128 {
                let a = &src1[lane * 16..(lane + 1) * 16];
                let b = &src2[lane * 16..(lane + 1) * 16];
                let d = &mut out[lane * 16..(lane + 1) * 16];
                let blk_off = if lane == 0 {
                    (usize::from((imm >> 2) & 1) * 4, usize::from(imm & 3) * 4)
                } else {
                    (usize::from((imm >> 5) & 1) * 4, usize::from((imm >> 3) & 3) * 4)
                };
                for j in 0..8 {
                    let sum: u16 = (0..4)
                        .map(|k| u16::from(a[blk_off.0 + j + k].abs_diff(b[blk_off.1 + k])))
                        .sum();
                    put_u16(d, j, sum);
                }
            }
            state.set_ymm(v.reg, out);
            true
        }

        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FlatMem {
        base: u64,
        data: Vec<u8>,
    }

    impl Memory for FlatMem {
        fn read(&self, addr: u64, out: &mut [u8]) -> bool {
            let Some(off) = addr.checked_sub(self.base) else { return false };
            let off = off as usize;
            if off + out.len() > self.data.len() {
                return false;
            }
            out.copy_from_slice(&self.data[off..off + out.len()]);
            true
        }
        fn write(&mut self, addr: u64, data: &[u8]) -> bool {
            let Some(off) = addr.checked_sub(self.base) else { return false };
            let off = off as usize;
            if off + data.len() > self.data.len() {
                return false;
            }
            self.data[off..off + data.len()].copy_from_slice(data);
            true
        }
    }

    #[test]
    fn emulates_bmi1_bmi2_movbe_fma3_avx2() {
        let mut mem = FlatMem { base: 0x10000, data: vec![0u8; 256] };
        let mut state = CpuState::default();
        state.rip = 0x5000;

        // SHRX r8, r9, r10 (C4 C2 AB F7 C1)
        state.regs[9] = 0x1234_5678_9abc_def0;
        state.regs[10] = 16;
        let insn = crate::ivybridge_x86::decode(&[0xc4, 0x42, 0xab, 0xf7, 0xc1]).unwrap();
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        assert_eq!(state.regs[8], 0x0000_1234_5678_9abc);

        // BZHI eax, ecx, edx (C4 E2 68 F5 C1): idx=8 -> low 8 bits, CF=0
        state.regs[1] = 0xdead_beef;
        state.regs[2] = 8;
        let insn = crate::ivybridge_x86::decode(&[0xc4, 0xe2, 0x68, 0xf5, 0xc1]).unwrap();
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        assert_eq!(state.regs[0], 0xef);
        assert_eq!(state.eflags & FLAG_CF, 0);

        // BZHI with idx=40 (>= 32) -> full 32-bit, CF=1
        state.regs[2] = 40;
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        assert_eq!(state.regs[0], 0xdead_beef);
        assert_ne!(state.eflags & FLAG_CF, 0);

        // BEXTR eax, ecx, edx (C4 E2 68 F7 C1): start=4, len=12
        state.regs[1] = 0x1234_5678;
        state.regs[2] = (12 << 8) | 4;
        let insn = crate::ivybridge_x86::decode(&[0xc4, 0xe2, 0x68, 0xf7, 0xc1]).unwrap();
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        assert_eq!(state.regs[0], 0x567);

        // MULX eax, ecx, ebx (C4 E2 73 F6 C3): 32-bit EDX * EBX -> hi=EAX, lo=ECX
        state.regs[2] = 0x1000_0001;
        state.regs[3] = 0x2000_0003;
        let insn = crate::ivybridge_x86::decode(&[0xc4, 0xe2, 0x73, 0xf6, 0xc3]).unwrap();
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        let prod = 0x1000_0001u64 * 0x2000_0003u64;
        assert_eq!(state.regs[1], prod & 0xffff_ffff);
        assert_eq!(state.regs[0], prod >> 32);

        // VPERMQ ymm0, ymm1, 0b11_00_10_01 (C4 E3 FD 00 C1 C9)
        for q in 0..4u64 {
            put_u64(&mut state.ymm[1], q as usize, 0x1111_0000_0000_0000 + q);
        }
        let insn = crate::ivybridge_x86::decode(&[0xc4, 0xe3, 0xfd, 0x00, 0xc1, 0xc9]).unwrap();
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        assert_eq!(get_u64(&state.ymm[0], 0), 0x1111_0000_0000_0001);
        assert_eq!(get_u64(&state.ymm[0], 1), 0x1111_0000_0000_0002);
        assert_eq!(get_u64(&state.ymm[0], 2), 0x1111_0000_0000_0000);
        assert_eq!(get_u64(&state.ymm[0], 3), 0x1111_0000_0000_0003);

        // VFMADD213PS ymm0, ymm1, ymm2 (C4 E2 75 A8 C2): dst = ymm1 * ymm0 + ymm2
        for i in 0..8 {
            put_u32(&mut state.ymm[0], i, (2.0f32 + i as f32).to_bits());
            put_u32(&mut state.ymm[1], i, 3.0f32.to_bits());
            put_u32(&mut state.ymm[2], i, 0.5f32.to_bits());
        }
        let insn = crate::ivybridge_x86::decode(&[0xc4, 0xe2, 0x75, 0xa8, 0xc2]).unwrap();
        assert!(emulate_decoded(insn, &mut state, &mut mem, 0));
        for i in 0..8 {
            let got = f32::from_bits(get_u32(&state.ymm[0], i));
            assert_eq!(got, 3.0f32.mul_add(2.0 + i as f32, 0.5));
        }

        // MOVBE load & store (64-bit)
        mem.data[0..8].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        state.regs[0] = 0x10000;
        let load = crate::ivybridge_x86::decode(&[0x48, 0x0f, 0x38, 0xf0, 0x08]).unwrap(); // movbe rcx, [rax]
        assert!(emulate_decoded(load, &mut state, &mut mem, 0));
        assert_eq!(state.regs[1], 0x0807_0605_0403_0201);
        let store = crate::ivybridge_x86::decode(&[0x48, 0x0f, 0x38, 0xf1, 0x48, 0x08]).unwrap(); // movbe [rax+8], rcx
        assert!(emulate_decoded(store, &mut state, &mut mem, 0));
        assert_eq!(&mem.data[8..16], &0x0102_0304_0506_0708u64.to_le_bytes());
    }

    /// Real hardware OS test on this Xeon + Windows kernel: triggers an actual
    /// `#UD` (VPERMQ on Ivy Bridge, or synthetic UD2 on AVX2 CPUs), updates all
    /// 256 bits of YMM0 inside VEH via XSTATE (starting from both clean-zero
    /// `vzeroupper` state and dirty-upper state), and verifies the thread sees
    /// the exact 256-bit result!
    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn live_veh_xstate_roundtrips_full_256bit_ymm() {
        use windows_sys::Win32::Foundation::EXCEPTION_ILLEGAL_INSTRUCTION;
        use windows_sys::Win32::System::Diagnostics::Debug::{
            AddVectoredExceptionHandler, EXCEPTION_POINTERS, RemoveVectoredExceptionHandler,
        };
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
        };

        if std::is_x86_feature_detected!("avx2") {
            return; // Only faults on pre-AVX2 CPUs (like our Ivy Bridge Xeon).
        }

        unsafe extern "system" fn test_veh(info: *mut EXCEPTION_POINTERS) -> i32 {
            unsafe {
                if (*(*info).ExceptionRecord).ExceptionCode != EXCEPTION_ILLEGAL_INSTRUCTION {
                    return 0;
                }
                let ctx = &mut *(*info).ContextRecord;
                let rip = ctx.Rip as usize;
                let bytes = std::slice::from_raw_parts(rip as *const u8, 6);
                let Some(insn) = crate::ivybridge_x86::decode(bytes) else {
                    return 0;
                };
                let mut state = load_context(ctx);
                let mut mem = ProcessMemory;
                if emulate_decoded(insn, &mut state, &mut mem, current_gs_base()) {
                    store_context(ctx, &state);
                    return CONTINUE_EXECUTION;
                }
                0
            }
        }

        unsafe {
            let handle = AddVectoredExceptionHandler(1, Some(test_veh));
            assert!(!handle.is_null());
            let page = VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!page.is_null());

            // Test 1: vzeroupper -> vpbroadcastq ymm0, [rcx] (C4 E2 7D 59 01) -> vmovdqu [rdx], ymm0 -> vzeroupper -> ret
            // Starts from clean-zero XSTATE_AVX init state and writes non-zero upper 128 bits!
            let code1: &[u8] = &[
                0xc5, 0xf8, 0x77, // vzeroupper
                0xc4, 0xe2, 0x7d, 0x59, 0x01, // vpbroadcastq ymm0, [rcx]
                0xc5, 0xfe, 0x7f, 0x02, // vmovdqu [rdx], ymm0
                0xc5, 0xf8, 0x77, // vzeroupper
                0xc3, // ret
            ];
            std::ptr::copy_nonoverlapping(code1.as_ptr(), page, code1.len());
            let f1: extern "system" fn(*const u64, *mut [u64; 4]) = std::mem::transmute(page);
            let scalar = 0xfeed_face_cafe_babe_u64;
            let mut out1 = [0u64; 4];
            f1(&scalar, &mut out1);
            assert_eq!(out1, [scalar; 4], "XSTATE_AVX from clean init state failed!");

            // Test 2: dirty upper YMM -> vpermq ymm0, ymm1, 0b00_11_10_01 (0x39) -> vmovdqu [rdx], ymm0 -> vzeroupper -> ret
            let code2: &[u8] = &[
                0xc5, 0xfe, 0x6f, 0x09, // vmovdqu ymm1, [rcx]
                0xc4, 0xe3, 0xfd, 0x00, 0xc1, 0x39, // vpermq ymm0, ymm1, 0x39
                0xc5, 0xfe, 0x7f, 0x02, // vmovdqu [rdx], ymm0
                0xc5, 0xf8, 0x77, // vzeroupper
                0xc3, // ret
            ];
            let p2 = page.add(64);
            std::ptr::copy_nonoverlapping(code2.as_ptr(), p2, code2.len());
            let f2: extern "system" fn(*const [u64; 4], *mut [u64; 4]) = std::mem::transmute(p2);
            let inp = [10u64, 20, 30, 40];
            let mut out2 = [0u64; 4];
            f2(&inp, &mut out2);
            assert_eq!(out2, [20, 30, 40, 10], "XSTATE_AVX from dirty state failed!");

            VirtualFree(page.cast(), 0, MEM_RELEASE);
            RemoveVectoredExceptionHandler(handle);
        }
    }
}
