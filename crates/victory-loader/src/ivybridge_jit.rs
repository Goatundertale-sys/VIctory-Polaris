//! Tier-2 load-time native Ivy Bridge stub emitter (`ivybridge_jit.rs`).
//!
//! Emits W^X-sealed native AVX1/x86-64 machine-code stubs in a nearby slab
//! (`±1.5 GiB` of each mapped image) before any title thread starts, and
//! replaces `>= 5`-byte incompatible sites (plus safely fused 4-byte sites)
//! with `E9 rel32` (+ NOPs) jumps.
//!
//! Supported native stubs:
//! * `LZCNT` / `TZCNT` (16/32/64-bit, reg & mem, optional fused next instruction)
//! * `BMI1`: `andn`, `bextr`, `blsr`, `blsi`
//! * `BMI2`: `shlx`, `shrx`, `sarx`, `rorx`, `bzhi`, `mulx`
//! * `MOVBE`: 16/32/64-bit load & store
//! * `FMA3`: all 132/213/231 packed & scalar f32/f64 variants (toggleable via `VICTORY_IVYBRIDGE_STUB_FMA=0`)
//! * `AVX2`: generic 2-lane 256-bit integer splitter (~65 mnemonics), `vpermq`/`vpermpd`,
//!   all `vpbroadcast*`/`vbroadcast*`, all 12 `vpmovsx*`/`vpmovzx*`, `vpmovmskb`.
//!
//! Any site not supported by a native stub (or whose `RIP`-relative operand
//! exceeds `i32`) is cleanly skipped so Tier-1 VEH (`ivybridge_emu.rs`) handles it.

use std::sync::{Mutex, OnceLock};

use crate::ivybridge_bit_count::{Address as BcAddr, Base as BcBase, BitCount, Segment, Source as BcSrc, Width as BcWidth};
use crate::ivybridge_x86::{Base, DecodedInsn, MemAddr, MovbeInsn, Operand, VexInsn};

fn stub_fma_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_IVYBRIDGE_STUB_FMA").is_none_or(|v| v != "0"))
}

/// Allocated executable stub slabs kept alive for the lifetime of the process
/// (or freed if an image is unloaded).
static SLABS: OnceLock<Mutex<Vec<(usize, usize, usize)>>> = OnceLock::new();

/// A writable code slab allocated within `±1.5 GiB` of a mapped image.
pub struct StubSlab {
    base: usize,
    cap: usize,
    used: usize,
    image_base: usize,
}

impl StubSlab {
    /// Allocates a `cap`-byte RW slab reachable by `E9 rel32` from `[image_base, image_end)`.
    pub fn allocate_near(image_base: usize, image_end: usize, cap: usize) -> Option<Self> {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let cap = cap.next_multiple_of(64 * 1024);
        let align = 0x10_0000usize; // 1 MiB step
        let start_lo = image_base & !0xffff;
        let start_hi = (image_end + 0xffff) & !0xffff;
        let max_dist = 0x6000_0000usize; // 1.5 GiB safely within signed 2 GiB

        let fits_rel32 = |addr: usize| -> bool {
            let slab_end = addr.saturating_add(cap);
            i32::try_from(slab_end as i64 - image_base as i64).is_ok()
                && i32::try_from(addr as i64 - image_end as i64).is_ok()
        };

        for dist in (align..max_dist).step_by(align) {
            for cand in [start_lo.checked_sub(dist), start_hi.checked_add(dist)]
                .into_iter()
                .flatten()
            {
                let cand = cand & !0xffff;
                if cand < 0x1000_0000 || !fits_rel32(cand) {
                    continue;
                }
                // SAFETY: asks Windows to reserve+commit fresh memory at `cand`.
                let got = unsafe {
                    VirtualAlloc(cand as *const _, cap, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                } as usize;
                if got != 0 {
                    if fits_rel32(got) {
                        return Some(Self {
                            base: got,
                            cap,
                            used: 0,
                            image_base,
                        });
                    }
                    // SAFETY: freeing unused allocation if OS ignored hint.
                    unsafe {
                        windows_sys::Win32::System::Memory::VirtualFree(
                            got as *mut _,
                            0,
                            windows_sys::Win32::System::Memory::MEM_RELEASE,
                        );
                    }
                }
            }
        }
        None
    }

    pub fn next_addr(&self) -> usize {
        self.base + self.used
    }

    pub fn remaining(&self) -> usize {
        self.cap.saturating_sub(self.used)
    }

    pub fn emit(&mut self, bytes: &[u8]) -> Option<usize> {
        let aligned = bytes.len().next_multiple_of(4);
        if self.used + aligned > self.cap {
            return None;
        }
        let addr = self.base + self.used;
        // SAFETY: `self.base..self.base+self.cap` is owned RW memory.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len());
            for pad in bytes.len()..aligned {
                *((addr + pad) as *mut u8) = 0xcc;
            }
        }
        self.used += aligned;
        Some(addr)
    }

    /// Seals the slab to `PAGE_EXECUTE_READ` (W^X) and flushes the instruction cache.
    pub fn seal(self) -> usize {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut old = 0u32;
        if self.used > 0 {
            // SAFETY: sealing our owned slab before any thread executes it.
            unsafe {
                VirtualProtect(self.base as *const _, self.cap, PAGE_EXECUTE_READ, &mut old);
                FlushInstructionCache(GetCurrentProcess(), self.base as *const _, self.used);
            }
            let slabs = SLABS.get_or_init(|| Mutex::new(Vec::new()));
            slabs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((self.image_base, self.base, self.cap));
        } else {
            unsafe {
                windows_sys::Win32::System::Memory::VirtualFree(
                    self.base as *mut _,
                    0,
                    windows_sys::Win32::System::Memory::MEM_RELEASE,
                );
            }
        }
        self.used
    }
}

/// Frees any stub slabs associated with an unloaded image base.
pub fn free_slabs_for_image(image_base: usize) {
    let Some(slabs) = SLABS.get() else { return };
    let mut guard = slabs.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|&(img, base, _)| {
        if img == image_base {
            // SAFETY: caller guarantees no thread executes code from this image.
            unsafe {
                windows_sys::Win32::System::Memory::VirtualFree(
                    base as *mut _,
                    0,
                    windows_sys::Win32::System::Memory::MEM_RELEASE,
                );
            }
            false
        } else {
            true
        }
    });
}

// ============================================================================
// Mini x86-64 / AVX1 assembler
// ============================================================================

struct Asm {
    buf: Vec<u8>,
    stub_base: usize,
}

impl Asm {
    fn new(stub_base: usize) -> Self {
        Self {
            buf: Vec::with_capacity(96),
            stub_base,
        }
    }

    fn pc(&self) -> usize {
        self.stub_base + self.buf.len()
    }

    fn emit(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    fn push_r64(&mut self, r: u8) {
        if r >= 8 {
            self.buf.push(0x41);
        }
        self.buf.push(0x50 | (r & 7));
    }

    fn pop_r64(&mut self, r: u8) {
        if r >= 8 {
            self.buf.push(0x41);
        }
        self.buf.push(0x58 | (r & 7));
    }

    fn pushfq(&mut self) {
        self.buf.push(0x9c);
    }

    fn popfq(&mut self) {
        self.buf.push(0x9d);
    }

    fn stc(&mut self) {
        self.buf.push(0xf9);
    }

    fn sub_rsp_imm8(&mut self, imm: u8) {
        // Use LEA so EFLAGS are strictly preserved across AVX2/FMA3 stubs!
        debug_assert!(imm <= 127);
        self.emit(&[0x48, 0x8d, 0x64, 0x24, (-(imm as i8)) as u8]);
    }

    fn add_rsp_imm8(&mut self, imm: u8) {
        // Use LEA so EFLAGS are strictly preserved across AVX2/FMA3 stubs!
        debug_assert!(imm <= 127);
        self.emit(&[0x48, 0x8d, 0x64, 0x24, imm]);
    }

    fn rex(&mut self, w: bool, r: u8, x: u8, b: u8, force: bool) {
        let mut v = 0x40u8;
        if w { v |= 8; }
        if r >= 8 { v |= 4; }
        if x >= 8 { v |= 2; }
        if b >= 8 { v |= 1; }
        if v != 0x40 || force {
            self.buf.push(v);
        }
    }

    fn mov_r_r(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, src, 0, dst, false);
        self.emit(&[0x89, 0xc0 | ((src & 7) << 3) | (dst & 7)]);
    }

    fn mov_r16_r16(&mut self, dst: u8, src: u8) {
        self.buf.push(0x66);
        self.rex(false, src, 0, dst, false);
        self.emit(&[0x89, 0xc0 | ((src & 7) << 3) | (dst & 7)]);
    }

    fn mov_r32_imm32(&mut self, dst: u8, imm: u32) {
        self.rex(false, 0, 0, dst, false);
        self.buf.push(0xb8 | (dst & 7));
        self.emit(&imm.to_le_bytes());
    }

    fn mov_r16_imm16(&mut self, dst: u8, imm: u16) {
        self.buf.push(0x66);
        self.rex(false, 0, 0, dst, false);
        self.buf.push(0xb8 | (dst & 7));
        self.emit(&imm.to_le_bytes());
    }

    fn mov_r_rsp_disp8(&mut self, dst: u8, disp: i8, w64: bool) {
        self.rex(w64, dst, 0, 4, false);
        self.emit(&[0x8b, 0x44 | ((dst & 7) << 3), 0x24, disp as u8]);
    }

    fn mov_rsp_disp8_r(&mut self, disp: i8, src: u8, w64: bool) {
        self.rex(w64, src, 0, 4, false);
        self.emit(&[0x89, 0x44 | ((src & 7) << 3), 0x24, disp as u8]);
    }

    fn mov_rsp_disp8_imm32(&mut self, disp: i8, imm: u32) {
        self.emit(&[0xc7, 0x44, 0x24, disp as u8]);
        self.emit(&imm.to_le_bytes());
    }

    fn xor_r_r(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, src, 0, dst, false);
        self.emit(&[0x31, 0xc0 | ((src & 7) << 3) | (dst & 7)]);
    }

    fn xor_r_imm8(&mut self, dst: u8, imm: i8, w64: bool) {
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0x83, 0xf0 | (dst & 7), imm as u8]);
    }

    fn and_r_r(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, src, 0, dst, false);
        self.emit(&[0x21, 0xc0 | ((src & 7) << 3) | (dst & 7)]);
    }

    fn and_r32_imm32(&mut self, dst: u8, imm: u32) {
        self.rex(false, 0, 0, dst, false);
        self.emit(&[0x81, 0xe0 | (dst & 7)]);
        self.emit(&imm.to_le_bytes());
    }

    fn or_r_r(&mut self, dst: u8, src: u8, w64: bool) {
        self.rex(w64, src, 0, dst, false);
        self.emit(&[0x09, 0xc0 | ((src & 7) << 3) | (dst & 7)]);
    }

    fn not_r(&mut self, dst: u8, w64: bool) {
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0xf7, 0xd0 | (dst & 7)]);
    }

    fn neg_r(&mut self, dst: u8, w64: bool) {
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0xf7, 0xd8 | (dst & 7)]);
    }

    fn dec_r(&mut self, dst: u8, w64: bool) {
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0xff, 0xc8 | (dst & 7)]);
    }

    fn test_r_r(&mut self, a: u8, b: u8, w64: bool) {
        self.rex(w64, b, 0, a, false);
        self.emit(&[0x85, 0xc0 | ((b & 7) << 3) | (a & 7)]);
    }

    fn cmp_r_imm8(&mut self, r: u8, imm: i8, w64: bool) {
        self.rex(w64, 0, 0, r, false);
        self.emit(&[0x83, 0xf8 | (r & 7), imm as u8]);
    }

    fn shift_r_cl(&mut self, ext: u8, dst: u8, w64: bool) {
        // ext: 4=shl, 5=shr, 7=sar
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0xd3, 0xc0 | ((ext & 7) << 3) | (dst & 7)]);
    }

    fn shift_r_imm8(&mut self, ext: u8, dst: u8, imm: u8, w64: bool) {
        // ext: 0=rol, 1=ror, 4=shl, 5=shr, 7=sar
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0xc1, 0xc0 | ((ext & 7) << 3) | (dst & 7), imm]);
    }

    fn rol_r16_imm8(&mut self, dst: u8, imm: u8) {
        self.buf.push(0x66);
        self.rex(false, 0, 0, dst, false);
        self.emit(&[0xc1, 0xc0 | (dst & 7), imm]);
    }

    fn bswap_r(&mut self, dst: u8, w64: bool) {
        self.rex(w64, 0, 0, dst, false);
        self.emit(&[0x0f, 0xc8 | (dst & 7)]);
    }

    fn mul_r(&mut self, src: u8, w64: bool) {
        self.rex(w64, 0, 0, src, false);
        self.emit(&[0xf7, 0xe0 | (src & 7)]);
    }

    fn bsf_or_bsr(&mut self, leading: bool, dst: u8, src: u8, w64: bool) {
        self.rex(w64, dst, 0, src, false);
        self.emit(&[0x0f, if leading { 0xbd } else { 0xbc }, 0xc0 | ((dst & 7) << 3) | (src & 7)]);
    }

    fn lea_r_r_minus1(&mut self, dst: u8, src: u8, w64: bool) {
        // lea dst, [src - 1]
        self.rex(w64, dst, 0, src, false);
        if (src & 7) == 4 {
            self.emit(&[0x8d, 0x44 | ((dst & 7) << 3), 0x24, 0xff]);
        } else {
            self.emit(&[0x8d, 0x40 | ((dst & 7) << 3) | (src & 7), 0xff]);
        }
    }

    fn jcc_rel8_placeholder(&mut self, cc: u8) -> usize {
        self.buf.push(cc);
        let pos = self.buf.len();
        self.buf.push(0);
        pos
    }

    fn jmp_rel8_placeholder(&mut self) -> usize {
        self.buf.push(0xeb);
        let pos = self.buf.len();
        self.buf.push(0);
        pos
    }

    fn patch_rel8(&mut self, pos: usize) -> bool {
        let delta = self.buf.len() as isize - (pos as isize + 1);
        let Ok(d) = i8::try_from(delta) else {
            return false;
        };
        self.buf[pos] = d as u8;
        true
    }

    fn jmp_abs(&mut self, target: usize) -> bool {
        let here = self.pc();
        let Some(j) = crate::console_insn::jump(here, target) else {
            return false;
        };
        self.emit(&j);
        true
    }

    /// Emits a VEX3 header (`C4 ...`), always 3 bytes.
    fn vex3(&mut self, map: u8, w: bool, l: bool, pp: u8, r: u8, x: u8, b: u8, vvvv: u8) {
        let b1 = (if r < 8 { 0x80 } else { 0 })
            | (if x < 8 { 0x40 } else { 0 })
            | (if b < 8 { 0x20 } else { 0 })
            | (map & 0x1f);
        let b2 = (if w { 0x80 } else { 0 })
            | (((!vvvv) & 0x0f) << 3)
            | (if l { 4 } else { 0 })
            | (pp & 3);
        self.emit(&[0xc4, b1, b2]);
    }

    fn cmovcc_r_r(&mut self, cc: u8, dst: u8, src: u8, w64: bool) {
        // 0F 4x /r: cc = 0x43 (cmovae), 0x47 (cmova)
        self.rex(w64, dst, 0, src, false);
        self.emit(&[0x0f, cc, 0xc0 | ((dst & 7) << 3) | (src & 7)]);
    }

    fn mov_r32_rsp_idx4(&mut self, dst: u8, idx: u8) {
        // mov dst32, dword ptr [rsp + idx*4] (idx != 4)
        self.rex(false, dst, idx, 4, false);
        self.emit(&[0x8b, 0x04 | ((dst & 7) << 3), 0x80 | ((idx & 7) << 3) | 4]);
    }

    fn vmovdqu_load_xmm(&mut self, reg: u8, disp: i8) {
        // vmovdqu xmm_reg, [rsp + disp] (VEX.128.F3.0F 6F /r)
        self.vex3(1, false, false, 2, reg, 0, 4, 0);
        self.emit(&[0x6f, 0x44 | ((reg & 7) << 3), 0x24, disp as u8]);
    }

    fn vmovdqu_save_ymm(&mut self, disp: i8, reg: u8) {
        // vmovdqu [rsp + disp], ymm_reg  (VEX.256.F3.0F 7F /r)
        self.vex3(1, false, true, 2, reg, 0, 4, 0);
        self.emit(&[0x7f, 0x44 | ((reg & 7) << 3), 0x24, disp as u8]);
    }

    fn vmovdqu_load_ymm(&mut self, reg: u8, disp: i8) {
        // vmovdqu ymm_reg, [rsp + disp]  (VEX.256.F3.0F 6F /r)
        self.vex3(1, false, true, 2, reg, 0, 4, 0);
        self.emit(&[0x6f, 0x44 | ((reg & 7) << 3), 0x24, disp as u8]);
    }

    fn vextractf128_r(&mut self, dst_xmm: u8, src_ymm: u8, imm: u8) {
        // vextractf128 xmm_dst, ymm_src, imm  (VEX.256.66.0F3A.W0 19 /r ib, dst in rm, src in reg!)
        self.vex3(3, false, true, 1, src_ymm, 0, dst_xmm, 0);
        self.emit(&[0x19, 0xc0 | ((src_ymm & 7) << 3) | (dst_xmm & 7), imm]);
    }

    fn vinsertf128_r(&mut self, dst_ymm: u8, src1_ymm: u8, src2_xmm: u8, imm: u8) {
        // vinsertf128 ymm_dst, ymm_src1, xmm_src2, imm  (VEX.256.66.0F3A.W0 18 /r ib)
        self.vex3(3, false, true, 1, dst_ymm, 0, src2_xmm, src1_ymm);
        self.emit(&[0x18, 0xc0 | ((dst_ymm & 7) << 3) | (src2_xmm & 7), imm]);
    }

    /// Computes `(x_ext_reg, b_ext_reg)` for a [`MemAddr`].
    fn mem_xb(mem: &MemAddr) -> (u8, u8) {
        let x = mem.index.map_or(0, |(r, _)| r);
        let b = match mem.base {
            Base::Reg(r) => r,
            _ => 0,
        };
        (x, b)
    }

    /// Emits ModRM + SIB + displacement for `mem`, adjusting `RSP` by `stack_delta`,
    /// adding `extra_disp` (e.g. `+16` for high 128-bit lane), and relocating `RIP`-relative
    /// displacements relative to `orig_next_rip` (accounting for `trailing_imm` bytes after disp32).
    fn emit_mem_modrm(
        &mut self,
        reg_field: u8,
        mem: &MemAddr,
        stack_delta: i32,
        extra_disp: i32,
        orig_next_rip: u64,
        trailing_imm: usize,
    ) -> bool {
        if mem.addr32 || mem.vsib || mem.segment == Segment::Fs {
            return false;
        }
        let reg3 = (reg_field & 7) << 3;
        match mem.base {
            Base::RipRel => {
                let target = orig_next_rip
                    .wrapping_add_signed(i64::from(mem.disp))
                    .wrapping_add_signed(i64::from(extra_disp));
                let next_stub_ip = self.pc() as i64 + 1 + 4 + trailing_imm as i64;
                let Ok(rel) = i32::try_from(target as i64 - next_stub_ip) else {
                    return false;
                };
                self.buf.push(0x05 | reg3); // mod=00, rm=5 (rip+disp32)
                self.emit(&rel.to_le_bytes());
                true
            }
            Base::Zero => {
                let Ok(disp) = i32::try_from(i64::from(mem.disp) + i64::from(extra_disp)) else {
                    return false;
                };
                self.buf.push(0x04 | reg3); // mod=00, rm=4 (SIB)
                let sib = match mem.index {
                    Some((idx, scale)) => (scale << 6) | ((idx & 7) << 3) | 5,
                    None => (4 << 3) | 5,
                };
                self.buf.push(sib);
                self.emit(&disp.to_le_bytes());
                true
            }
            Base::Reg(base_r) => {
                let mut total = i64::from(mem.disp) + i64::from(extra_disp);
                if base_r == 4 {
                    total += i64::from(stack_delta);
                }
                let Ok(disp) = i32::try_from(total) else {
                    return false;
                };
                let b3 = base_r & 7;
                let need_sib = mem.index.is_some() || b3 == 4;
                let (mode, disp_sz) = if disp == 0 && b3 != 5 {
                    (0u8, 0usize)
                } else if i8::try_from(disp).is_ok() {
                    (1u8, 1usize)
                } else {
                    (2u8, 4usize)
                };
                if need_sib {
                    self.buf.push((mode << 6) | reg3 | 4);
                    let (idx3, scale) = match mem.index {
                        Some((idx, s)) => (idx & 7, s),
                        None => (4, 0),
                    };
                    self.buf.push((scale << 6) | (idx3 << 3) | b3);
                } else {
                    self.buf.push((mode << 6) | reg3 | b3);
                }
                match disp_sz {
                    1 => self.buf.push(disp as i8 as u8),
                    4 => self.emit(&disp.to_le_bytes()),
                    _ => {}
                }
                true
            }
        }
    }

    /// Emits `mov dst, src_op` (32 or 64-bit; for 16-bit use `movzx_r32_op16`).
    fn mov_r_op(
        &mut self,
        dst: u8,
        op: Operand,
        w64: bool,
        stack_delta: i32,
        orig_next_rip: u64,
    ) -> bool {
        match op {
            Operand::Reg(s) => {
                self.mov_r_r(dst, s, w64);
                true
            }
            Operand::Mem(m) => {
                if m.segment == Segment::Gs {
                    self.buf.push(0x65);
                }
                let (x, b) = Self::mem_xb(&m);
                self.rex(w64, dst, x, b, false);
                self.buf.push(0x8b);
                self.emit_mem_modrm(dst, &m, stack_delta, 0, orig_next_rip, 0)
            }
        }
    }

    /// Emits `movzx dst32, r/m16` (0F B7) or `movzx dst32, r/m8` (0F B6).
    fn movzx_r32_mem(
        &mut self,
        dst: u8,
        m: &MemAddr,
        is_16: bool,
        stack_delta: i32,
        orig_next_rip: u64,
    ) -> bool {
        if m.segment == Segment::Gs {
            self.buf.push(0x65);
        }
        let (x, b) = Self::mem_xb(m);
        self.rex(false, dst, x, b, false);
        self.emit(&[0x0f, if is_16 { 0xb7 } else { 0xb6 }]);
        self.emit_mem_modrm(dst, m, stack_delta, 0, orig_next_rip, 0)
    }

    fn movzx_r32_r16(&mut self, dst: u8, src: u8) {
        self.rex(false, dst, 0, src, false);
        self.emit(&[0x0f, 0xb7, 0xc0 | ((dst & 7) << 3) | (src & 7)]);
    }

    /// Emits a generic VEX3 instruction with `rm: Operand` (either register or memory).
    #[allow(clippy::too_many_arguments)]
    fn emit_vex_op(
        &mut self,
        map: u8,
        w: bool,
        l: bool,
        pp: u8,
        reg: u8,
        vvvv: u8,
        opcode: u8,
        rm: Operand,
        imm8: Option<u8>,
        stack_delta: i32,
        extra_disp: i32,
        orig_next_rip: u64,
    ) -> bool {
        match rm {
            Operand::Reg(b) => {
                self.vex3(map, w, l, pp, reg, 0, b, vvvv);
                self.emit(&[opcode, 0xc0 | ((reg & 7) << 3) | (b & 7)]);
                if let Some(imm) = imm8 {
                    self.buf.push(imm);
                }
                true
            }
            Operand::Mem(m) => {
                if m.segment == Segment::Gs {
                    self.buf.push(0x65);
                }
                let (x, b) = Self::mem_xb(&m);
                self.vex3(map, w, l, pp, reg, x, b, vvvv);
                self.buf.push(opcode);
                let trailing = usize::from(imm8.is_some());
                if !self.emit_mem_modrm(reg, &m, stack_delta, extra_disp, orig_next_rip, trailing) {
                    return false;
                }
                if let Some(imm) = imm8 {
                    self.buf.push(imm);
                }
                true
            }
        }
    }
}

fn mem_gpr_mask(m: &MemAddr) -> u16 {
    let mut mask = 1u16 << 4; // always forbid RSP
    if let Base::Reg(r) = m.base {
        mask |= 1u16 << (r & 15);
    }
    if let Some((idx, _)) = m.index {
        if !m.vsib {
            mask |= 1u16 << (idx & 15);
        }
    }
    mask
}

fn op_gpr_mask(op: Operand) -> u16 {
    match op {
        Operand::Reg(r) => (1u16 << 4) | (1u16 << (r & 15)),
        Operand::Mem(m) => mem_gpr_mask(&m),
    }
}

fn pick_gpr(forbidden: u16) -> Option<u8> {
    // Prefer caller-saved regs first, never RSP (4).
    const ORDER: [u8; 15] = [0, 10, 11, 8, 9, 1, 2, 3, 5, 6, 7, 12, 13, 14, 15];
    ORDER.into_iter().find(|&r| (forbidden & (1u16 << r)) == 0)
}

fn pick_ymm(forbidden: u16) -> Option<u8> {
    (0u8..16).find(|&r| (forbidden & (1u16 << r)) == 0)
}

fn bc_addr_to_mem(a: BcAddr) -> MemAddr {
    MemAddr {
        segment: a.segment,
        addr32: a.addr32,
        base: match a.base {
            BcBase::Zero => Base::Zero,
            BcBase::Register(r) => Base::Reg(r as u8),
            BcBase::NextIp => Base::RipRel,
        },
        index: a.index.map(|(r, s)| (r as u8, s)),
        disp: a.displacement,
        vsib: false,
    }
}

// ============================================================================
// Stub Generators
// ============================================================================

/// Emits a fused `next_native` instruction, relocating `RIP`-relative VEX
/// operands when present (e.g. `vorps ymm, ymm, [rip + disp32]`).
fn emit_next_native(a: &mut Asm, next: &[u8], next_orig_next_rip: u64) -> bool {
    if let Some(v) = crate::ivybridge_x86::decode_vex(next)
        && v.len == next.len()
        && matches!(v.rm, Operand::Mem(m) if m.base == Base::RipRel)
    {
        return a.emit_vex_op(
            v.map,
            v.w,
            v.l,
            v.pp,
            v.reg,
            v.vvvv,
            v.opcode,
            v.rm,
            v.imm8,
            0,
            0,
            next_orig_next_rip,
        );
    }
    a.emit(next);
    true
}

/// Emits a native Ivy Bridge stub for `LZCNT`/`TZCNT`, optionally followed by
/// `next_native` (for fused 4-byte sites), jumping back to `return_addr`.
pub fn build_bitcount_stub(
    bc: BitCount,
    orig_addr: usize,
    stub_base: usize,
    next_native: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let dst = bc.destination as u8;
    if dst == 4 {
        return None;
    }
    let src_op = match bc.source {
        BcSrc::Register(r) => Operand::Reg(r as u8),
        BcSrc::Memory(a) => Operand::Mem(bc_addr_to_mem(a)),
    };
    let forbidden = (1u16 << 4) | (1u16 << dst) | op_gpr_mask(src_op);
    let t = pick_gpr(forbidden)?;
    let orig_next_rip = (orig_addr + bc.len) as u64;
    let return_addr = orig_addr + bc.len + next_native.map_or(0, |n| n.len());

    let mut a = Asm::new(stub_base);
    a.push_r64(t); // stack_delta = 8

    // Load source into `t` (zero-extended to 32-bit for Word).
    match bc.width {
        BcWidth::Word => match src_op {
            Operand::Reg(s) => a.movzx_r32_r16(t, s),
            Operand::Mem(m) => {
                if !a.movzx_r32_mem(t, &m, true, 8, orig_next_rip) {
                    return None;
                }
            }
        },
        BcWidth::Dword => {
            if !a.mov_r_op(t, src_op, false, 8, orig_next_rip) {
                return None;
            }
        }
        BcWidth::Qword => {
            if !a.mov_r_op(t, src_op, true, 8, orig_next_rip) {
                return None;
            }
        }
    }

    let w64 = bc.width == BcWidth::Qword;
    let bits: u32 = match bc.width {
        BcWidth::Word => 16,
        BcWidth::Dword => 32,
        BcWidth::Qword => 64,
    };

    a.bsf_or_bsr(bc.leading, t, t, w64);
    let jnz_pos = a.jcc_rel8_placeholder(0x75); // jnz .nonzero

    // Zero path: result = bits, CF = 1, ZF = 0
    match bc.width {
        BcWidth::Word => a.mov_r16_imm16(dst, 16),
        BcWidth::Dword => a.mov_r32_imm32(dst, 32),
        BcWidth::Qword => a.mov_r32_imm32(dst, 64),
    }
    a.cmp_r_imm8(t, 1, w64); // 0 - 1 => CF=1, ZF=0
    let jmp_done = a.jmp_rel8_placeholder();

    // Non-zero path
    if !a.patch_rel8(jnz_pos) {
        return None;
    }
    if bc.leading {
        // t = (bits - 1) ^ bsr; xor clears CF=0, OF=0, sets ZF=(t==0)
        a.xor_r_imm8(t, (bits - 1) as i8, w64);
    } else {
        // test sets ZF=(t==0), clears CF=0, OF=0
        a.test_r_r(t, t, w64);
    }
    match bc.width {
        BcWidth::Word => a.mov_r16_r16(dst, t),
        BcWidth::Dword => a.mov_r_r(dst, t, false),
        BcWidth::Qword => a.mov_r_r(dst, t, true),
    }

    if !a.patch_rel8(jmp_done) {
        return None;
    }
    a.pop_r64(t);
    if let Some(next) = next_native {
        if !emit_next_native(&mut a, next, return_addr as u64) {
            return None;
        }
    }
    if !a.jmp_abs(return_addr) {
        return None;
    }
    Some(a.buf)
}

/// Emits native Ivy Bridge code for a single decoded instruction (`VEX` or `MOVBE`)
/// without the trailing `jmp_abs` (so `S`, `S+next`, and `P` paired stubs all reuse it!).
fn emit_single_insn(a: &mut Asm, insn: DecodedInsn, orig_next_rip: u64) -> bool {
    match insn {
        DecodedInsn::Movbe(m) => emit_movbe_stub(a, m, orig_next_rip),
        DecodedInsn::Vex(v) => {
            if !v.l && emit_bmi_stub(a, v, orig_next_rip) {
                return true;
            }
            if v.map == 2 && v.pp == 1 && matches!(v.opcode, 0x96..=0x9f | 0xa6..=0xaf | 0xb6..=0xbf) {
                if stub_fma_enabled() {
                    return emit_fma3_stub(a, v, orig_next_rip);
                }
                return false;
            }
            emit_avx2_stub(a, v, orig_next_rip)
        }
    }
}

/// Builds a complete stub for a single incompatible instruction (`S`), optionally
/// followed by a safe native instruction (`next_native`), jumping back to `return_addr`.
pub fn build_insn_stub(
    orig_bytes: &[u8],
    orig_addr: usize,
    stub_base: usize,
    next_native: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let insn = crate::ivybridge_x86::decode(orig_bytes)?;
    let len = match insn {
        DecodedInsn::Vex(v) => v.len,
        DecodedInsn::Movbe(m) => m.len,
    };
    if len != orig_bytes.len() {
        return None;
    }
    let orig_next_rip = (orig_addr + len) as u64;
    let return_addr = orig_addr + len + next_native.map_or(0, |n| n.len());
    let mut a = Asm::new(stub_base);
    if !emit_single_insn(&mut a, insn, orig_next_rip) {
        return None;
    }
    if let Some(next) = next_native {
        if !emit_next_native(&mut a, next, return_addr as u64) {
            return None;
        }
    }
    if !a.jmp_abs(return_addr) {
        return None;
    }
    Some(a.buf)
}

/// Builds a complete stub for a pair (`P`) of back-to-back incompatible instructions
/// (used when a 4-byte AVX2 instruction is immediately followed by another incompatible one).
pub fn build_pair_stub(
    first_bytes: &[u8],
    second_bytes: &[u8],
    orig_addr: usize,
    stub_base: usize,
) -> Option<Vec<u8>> {
    let i1 = crate::ivybridge_x86::decode(first_bytes)?;
    let i2 = crate::ivybridge_x86::decode(second_bytes)?;
    let l1 = match i1 { DecodedInsn::Vex(v) => v.len, DecodedInsn::Movbe(m) => m.len };
    let l2 = match i2 { DecodedInsn::Vex(v) => v.len, DecodedInsn::Movbe(m) => m.len };
    if l1 != first_bytes.len() || l2 != second_bytes.len() {
        return None;
    }
    let mut a = Asm::new(stub_base);
    if !emit_single_insn(&mut a, i1, (orig_addr + l1) as u64) {
        return None;
    }
    if !emit_single_insn(&mut a, i2, (orig_addr + l1 + l2) as u64) {
        return None;
    }
    if !a.jmp_abs(orig_addr + l1 + l2) {
        return None;
    }
    Some(a.buf)
}

fn emit_movbe_stub(a: &mut Asm, m: MovbeInsn, orig_next_rip: u64) -> bool {
    if m.reg == 4 {
        return false;
    }
    if !m.is_store {
        match m.width {
            4 | 8 => {
                if !a.mov_r_op(m.reg, Operand::Mem(m.mem), m.width == 8, 0, orig_next_rip) {
                    return false;
                }
                a.bswap_r(m.reg, m.width == 8);
                true
            }
            2 => {
                a.pushfq();
                if m.mem.segment == Segment::Gs { a.buf.push(0x65); }
                a.buf.push(0x66);
                let (x, b) = Asm::mem_xb(&m.mem);
                a.rex(false, m.reg, x, b, false);
                a.buf.push(0x8b);
                if !a.emit_mem_modrm(m.reg, &m.mem, 8, 0, orig_next_rip, 0) {
                    return false;
                }
                a.rol_r16_imm8(m.reg, 8);
                a.popfq();
                true
            }
            _ => false,
        }
    } else {
        let forbidden = (1u16 << 4) | (1u16 << m.reg) | mem_gpr_mask(&m.mem);
        let Some(t) = pick_gpr(forbidden) else { return false };
        match m.width {
            4 | 8 => {
                let w64 = m.width == 8;
                a.push_r64(t); // delta=8
                a.mov_r_r(t, m.reg, w64);
                a.bswap_r(t, w64);
                if m.mem.segment == Segment::Gs { a.buf.push(0x65); }
                let (x, b) = Asm::mem_xb(&m.mem);
                a.rex(w64, t, x, b, false);
                a.buf.push(0x89);
                if !a.emit_mem_modrm(t, &m.mem, 8, 0, orig_next_rip, 0) {
                    return false;
                }
                a.pop_r64(t);
                true
            }
            2 => {
                a.pushfq();
                a.push_r64(t); // delta=16
                a.mov_r16_r16(t, m.reg);
                a.rol_r16_imm8(t, 8);
                if m.mem.segment == Segment::Gs { a.buf.push(0x65); }
                a.buf.push(0x66);
                let (x, b) = Asm::mem_xb(&m.mem);
                a.rex(false, t, x, b, false);
                a.buf.push(0x89);
                if !a.emit_mem_modrm(t, &m.mem, 16, 0, orig_next_rip, 0) {
                    return false;
                }
                a.pop_r64(t);
                a.popfq();
                true
            }
            _ => false,
        }
    }
}

fn emit_bmi_stub(a: &mut Asm, v: VexInsn, orig_next_rip: u64) -> bool {
    let w = v.w;
    let bits: i8 = if w { 64 } else { 32 };
    match (v.map, v.pp, v.opcode) {
        // ANDN r, vvvv, rm
        (2, 0, 0xf2) => {
            if v.reg == 4 { return false; }
            let forbidden = (1u16 << 4) | (1u16 << v.reg) | (1u16 << v.vvvv) | op_gpr_mask(v.rm);
            let Some(t) = pick_gpr(forbidden) else { return false };
            a.push_r64(t); // delta = 8
            a.mov_r_r(t, v.vvvv, w);
            a.not_r(t, w);
            match v.rm {
                Operand::Reg(s) => a.and_r_r(t, s, w),
                Operand::Mem(m) => {
                    if m.segment == Segment::Gs { a.buf.push(0x65); }
                    let (x, b) = Asm::mem_xb(&m);
                    a.rex(w, t, x, b, false);
                    a.buf.push(0x23); // and r, r/m
                    if !a.emit_mem_modrm(t, &m, 8, 0, orig_next_rip, 0) {
                        return false;
                    }
                }
            }
            a.mov_r_r(v.reg, t, w);
            a.pop_r64(t);
            true
        }
        // BLSR (/1) and BLSI (/3)
        (2, 0, 0xf3) => {
            let ext = (v.modrm >> 3) & 7;
            if !matches!(ext, 1 | 3) || v.vvvv == 4 {
                return false;
            }
            let forbidden = (1u16 << 4) | (1u16 << v.vvvv) | op_gpr_mask(v.rm);
            let Some(t) = pick_gpr(forbidden) else { return false };
            let Some(u) = pick_gpr(forbidden | (1u16 << t)) else { return false };
            a.push_r64(t);
            a.push_r64(u); // delta = 16
            if !a.mov_r_op(t, v.rm, w, 16, orig_next_rip) {
                return false;
            }
            a.test_r_r(t, t, w);
            let jz = a.jcc_rel8_placeholder(0x74);
            if ext == 1 {
                // BLSR non-zero: u = (t - 1) & t -> ZF, SF, OF=0, CF=0
                a.lea_r_r_minus1(u, t, w);
                a.and_r_r(u, t, w);
            } else {
                // BLSI non-zero: u = (-t) & t -> ZF=0, SF, OF=0, then stc (CF=1)
                a.mov_r_r(u, t, w);
                a.neg_r(u, w);
                a.and_r_r(u, t, w);
                a.stc();
            }
            let jmp_done = a.jmp_rel8_placeholder();
            if !a.patch_rel8(jz) { return false; }
            // Zero path: u = 0, ZF=1, SF=0, OF=0, CF = (ext == 1)
            a.xor_r_r(u, u, w);
            if ext == 1 {
                a.stc();
            }
            if !a.patch_rel8(jmp_done) { return false; }
            a.mov_r_r(v.vvvv, u, w);
            a.pop_r64(u);
            a.pop_r64(t);
            true
        }
        // SHLX (pp=1), SARX (pp=2), SHRX (pp=3) — preserve all flags!
        (2, pp @ (1 | 2 | 3), 0xf7) => {
            if v.reg == 4 { return false; }
            let forbidden = (1u16 << 4) | (1u16 << 1 /* RCX */) | (1u16 << v.reg) | (1u16 << v.vvvv) | op_gpr_mask(v.rm);
            let Some(t) = pick_gpr(forbidden) else { return false };
            a.pushfq();    // +8
            a.push_r64(1); // +16 (saved RCX at [rsp+8])
            a.push_r64(t); // +24
            if !a.mov_r_op(t, v.rm, w, 24, orig_next_rip) {
                return false;
            }
            if v.vvvv != 1 {
                a.mov_r_r(1, v.vvvv, false);
            }
            let shift_ext = match pp { 1 => 4, 2 => 7, _ => 5 };
            a.shift_r_cl(shift_ext, t, w);
            if v.reg == 1 {
                if !w {
                    // 32-bit zero-extend into full 64-bit saved slot
                    a.mov_r_r(t, t, false);
                }
                a.mov_rsp_disp8_r(8, t, true);
            } else {
                a.mov_r_r(v.reg, t, w);
            }
            a.pop_r64(t);
            a.pop_r64(1);
            a.popfq();
            true
        }
        // RORX r, rm, imm8 — preserve all flags!
        (3, 3, 0xf0) => {
            let Some(imm) = v.imm8 else { return false };
            if v.reg == 4 { return false; }
            let cnt = imm & if w { 63 } else { 31 };
            a.pushfq(); // delta = 8
            if !a.mov_r_op(v.reg, v.rm, w, 8, orig_next_rip) {
                return false;
            }
            if cnt != 0 {
                a.shift_r_imm8(1 /* ror */, v.reg, cnt, w);
            }
            a.popfq();
            true
        }
        // BZHI r, rm, vvvv — sets CF, ZF, SF, OF=0!
        (2, 0, 0xf5) => {
            if v.reg == 4 { return false; }
            let forbidden = (1u16 << 4) | (1u16 << 1) | (1u16 << v.reg) | (1u16 << v.vvvv) | op_gpr_mask(v.rm);
            let Some(t) = pick_gpr(forbidden) else { return false };
            let Some(u) = pick_gpr(forbidden | (1u16 << t)) else { return false };
            a.push_r64(1); // [rsp+16] = saved RCX
            a.push_r64(t); // [rsp+8]
            a.push_r64(u); // [rsp+0], delta = 24
            if !a.mov_r_op(t, v.rm, w, 24, orig_next_rip) {
                return false;
            }
            if v.vvvv != 1 {
                a.mov_r_r(1, v.vvvv, false);
            }
            a.and_r32_imm32(1, 0xff);
            a.cmp_r_imm8(1, bits, false);
            let jae_sat = a.jcc_rel8_placeholder(0x73); // jae .saturate
            // 0 <= ecx < bits: mask = (1 << cl) - 1
            a.mov_r32_imm32(u, 1);
            a.shift_r_cl(4 /* shl */, u, w);
            a.dec_r(u, w);
            a.and_r_r(t, u, w); // sets ZF, SF, CF=0, OF=0!
            let jmp_done = a.jmp_rel8_placeholder();
            if !a.patch_rel8(jae_sat) { return false; }
            a.test_r_r(t, t, w); // sets ZF, SF, OF=0
            a.stc();             // CF=1
            if !a.patch_rel8(jmp_done) { return false; }
            if v.reg == 1 {
                if !w {
                    a.mov_r_r(t, t, false);
                }
                a.mov_rsp_disp8_r(16, t, true);
            } else {
                a.mov_r_r(v.reg, t, w);
            }
            a.pop_r64(u);
            a.pop_r64(t);
            a.pop_r64(1);
            true
        }
        // BEXTR r, rm, vvvv — sets ZF, clears CF, OF!
        (2, 0, 0xf7) => {
            if v.reg == 4 { return false; }
            let forbidden = (1u16 << 4) | (1u16 << 1) | (1u16 << v.reg) | (1u16 << v.vvvv) | op_gpr_mask(v.rm);
            let Some(t) = pick_gpr(forbidden) else { return false };
            let Some(u) = pick_gpr(forbidden | (1u16 << t)) else { return false };
            a.push_r64(1); // [rsp+16] = saved RCX
            a.push_r64(t); // [rsp+8]
            a.push_r64(u); // [rsp+0], delta = 24
            if !a.mov_r_op(t, v.rm, w, 24, orig_next_rip) {
                return false;
            }
            if v.vvvv != 1 {
                a.mov_r_r(1, v.vvvv, false);
            }
            a.mov_r_r(u, 1, false);
            a.shift_r_imm8(5 /* shr */, u, 8, false);
            a.and_r32_imm32(u, 0xff); // u = len
            a.and_r32_imm32(1, 0xff); // ecx = start
            a.cmp_r_imm8(1, bits, false);
            let jae_zero = a.jcc_rel8_placeholder(0x73);
            a.test_r_r(u, u, false);
            let jz_zero = a.jcc_rel8_placeholder(0x74);
            a.shift_r_cl(5 /* shr */, t, w);
            a.cmp_r_imm8(u, bits, false);
            let jae_full = a.jcc_rel8_placeholder(0x73);
            a.mov_r_r(1, u, false); // cl = len (< bits)
            a.mov_r32_imm32(u, 1);
            a.shift_r_cl(4 /* shl */, u, w);
            a.dec_r(u, w);
            a.and_r_r(t, u, w); // sets ZF, CF=0, OF=0
            let jmp_done1 = a.jmp_rel8_placeholder();
            if !a.patch_rel8(jae_zero) || !a.patch_rel8(jz_zero) { return false; }
            a.xor_r_r(t, t, w); // t=0, ZF=1, CF=0, OF=0
            let jmp_done2 = a.jmp_rel8_placeholder();
            if !a.patch_rel8(jae_full) { return false; }
            a.test_r_r(t, t, w); // sets ZF, CF=0, OF=0
            if !a.patch_rel8(jmp_done1) || !a.patch_rel8(jmp_done2) { return false; }
            if v.reg == 1 {
                if !w {
                    a.mov_r_r(t, t, false);
                }
                a.mov_rsp_disp8_r(16, t, true);
            } else {
                a.mov_r_r(v.reg, t, w);
            }
            a.pop_r64(u);
            a.pop_r64(t);
            a.pop_r64(1);
            true
        }
        // MULX r_hi, r_lo, rm (implicit src1 = RDX) — preserve all flags!
        (2, 3, 0xf6) => {
            if v.reg == 4 || v.vvvv == 4 { return false; }
            let forbidden = (1u16 << 4) | (1u16 << 0) | (1u16 << 2) | op_gpr_mask(v.rm);
            let Some(t) = pick_gpr(forbidden) else { return false };
            a.pushfq();    // +8
            a.push_r64(0); // +16 ([rsp+16] = saved RAX)
            a.push_r64(2); // +24 ([rsp+8] = saved RDX)
            a.push_r64(t); // +32 ([rsp+0] = saved t)
            if !a.mov_r_op(t, v.rm, w, 32, orig_next_rip) {
                return false;
            }
            a.mov_r_r(0, 2, w); // rax = rdx
            a.mul_r(t, w);      // rdx:rax = rax * t
            // Helper to store src_val_reg (0=rax or 2=rdx) into target (possibly 0, 2, t, or direct).
            let store_out = |a: &mut Asm, target: u8, val_reg: u8| {
                if target == 0 {
                    if !w { a.mov_r_r(val_reg, val_reg, false); }
                    a.mov_rsp_disp8_r(16, val_reg, true);
                } else if target == 2 {
                    if !w { a.mov_r_r(val_reg, val_reg, false); }
                    a.mov_rsp_disp8_r(8, val_reg, true);
                } else if target == t {
                    if !w { a.mov_r_r(val_reg, val_reg, false); }
                    a.mov_rsp_disp8_r(0, val_reg, true);
                } else {
                    a.mov_r_r(target, val_reg, w);
                }
            };
            // Write lo (vvvv) first, hi (reg) second so hi wins if hi == lo!
            store_out(a, v.vvvv, 0);
            store_out(a, v.reg, 2);
            a.pop_r64(t);
            a.pop_r64(2);
            a.pop_r64(0);
            a.popfq();
            true
        }
        _ => false,
    }
}

fn emit_fma3_stub(a: &mut Asm, v: VexInsn, orig_next_rip: u64) -> bool {
    let order = v.opcode >> 4; // 9=132, 10=213, 11=231
    let kind = v.opcode & 0x0f; // 6..=15
    let is_scalar = matches!(kind, 9 | 11 | 13 | 15);
    let is_pd = v.w;
    let l = if is_scalar { false } else { v.l };

    let mut used_ymm = (1u16 << v.reg) | (1u16 << v.vvvv);
    if let Operand::Reg(r) = v.rm {
        used_ymm |= 1u16 << r;
    }
    let Some(t1) = pick_ymm(used_ymm) else { return false };
    let Some(t2) = pick_ymm(used_ymm | (1u16 << t1)) else { return false };

    let need_sign_const = matches!(kind, 7 | 14 | 15);
    let frame: u8 = if need_sign_const { 72 } else { 64 };
    let delta = i32::from(frame);

    a.sub_rsp_imm8(frame);
    a.vmovdqu_save_ymm(0, t1);
    a.vmovdqu_save_ymm(32, t2);

    // Load memory rm into t2 so all 3 inputs are registers (a_r, b_r, c_r).
    let rm_reg = match v.rm {
        Operand::Reg(r) => r,
        Operand::Mem(m) => {
            if is_scalar {
                // vmovss (F3 0F 10) / vmovsd (F2 0F 10) — loads exact 4 or 8 bytes!
                let pp = if is_pd { 3 } else { 2 };
                if !a.emit_vex_op(1, false, false, pp, t2, 0, 0x10, Operand::Mem(m), None, delta, 0, orig_next_rip) {
                    return false;
                }
            } else {
                // vmovups (0F 10) / vmovupd (66 0F 10)
                let pp = if is_pd { 1 } else { 0 };
                if !a.emit_vex_op(1, false, l, pp, t2, 0, 0x10, Operand::Mem(m), None, delta, 0, orig_next_rip) {
                    return false;
                }
            }
            t2
        }
    };

    let (ar, br, cr) = match order {
        0x9 => (v.reg, rm_reg, v.vvvv), // 132
        0xa => (v.vvvv, v.reg, rm_reg), // 213
        0xb => (v.vvvv, rm_reg, v.reg), // 231
        _ => return false,
    };

    let fp_pp = if is_scalar {
        if is_pd { 3 } else { 2 } // F2=sd, F3=ss
    } else if is_pd {
        1 // 66=pd
    } else {
        0 // none=ps
    };

    // t1 = a * b (vmulps/pd/ss/sd: map=1, op=0x59)
    a.emit_vex_op(1, false, l, fp_pp, t1, ar, 0x59, Operand::Reg(br), None, delta, 0, orig_next_rip);

    let out_reg = if is_scalar { t1 } else { v.reg };
    match kind {
        // fmadd: t1 + c
        8 | 9 => {
            a.emit_vex_op(1, false, l, fp_pp, out_reg, t1, 0x58, Operand::Reg(cr), None, delta, 0, orig_next_rip);
        }
        // fmsub: t1 - c
        10 | 11 => {
            a.emit_vex_op(1, false, l, fp_pp, out_reg, t1, 0x5c, Operand::Reg(cr), None, delta, 0, orig_next_rip);
        }
        // fnmadd: c - t1
        12 | 13 => {
            a.emit_vex_op(1, false, l, fp_pp, out_reg, cr, 0x5c, Operand::Reg(t1), None, delta, 0, orig_next_rip);
        }
        // fnmsub: (-t1) - c (flip sign bit of t1 via vxorps/pd with sign constant at [rsp+64])
        14 | 15 => {
            if is_pd {
                a.mov_rsp_disp8_imm32(64, 0);
                a.mov_rsp_disp8_imm32(68, 0x8000_0000);
                // vmovsd / vbroadcastsd into t2 (note: if cr == t2, save? Wait: cr can be t2 if order=213 and rm was mem!)
                // Handle cr == t2 by flipping sign bit AFTER adding? No: -(t1 + c) != (-t1) - c for rounding,
                // wait: in double-rounded fast FMA, -(t1 + c) IS identical to (-t1) - c!
                // Compute t1 = t1 + c FIRST (before overwriting t2!), THEN negate t1!
                a.emit_vex_op(1, false, l, fp_pp, t1, t1, 0x58, Operand::Reg(cr), None, delta, 0, orig_next_rip);
                let sign_mem = MemAddr { segment: Segment::Flat, addr32: false, base: Base::Reg(4), index: None, disp: 64, vsib: false };
                if l {
                    a.emit_vex_op(2, false, true, 1, t2, 0, 0x19, Operand::Mem(sign_mem), None, 0, 0, orig_next_rip); // vbroadcastsd ymm_t2, [rsp+64]
                } else {
                    a.emit_vex_op(1, false, false, 3, t2, 0, 0x12, Operand::Mem(sign_mem), None, 0, 0, orig_next_rip); // vmovddup xmm_t2, [rsp+64]
                }
                a.emit_vex_op(1, false, l, 1, out_reg, t1, 0x57, Operand::Reg(t2), None, 0, 0, orig_next_rip); // vxorpd
            } else {
                a.mov_rsp_disp8_imm32(64, 0x8000_0000);
                a.emit_vex_op(1, false, l, fp_pp, t1, t1, 0x58, Operand::Reg(cr), None, delta, 0, orig_next_rip);
                let sign_mem = MemAddr { segment: Segment::Flat, addr32: false, base: Base::Reg(4), index: None, disp: 64, vsib: false };
                a.emit_vex_op(2, false, l, 1, t2, 0, 0x18, Operand::Mem(sign_mem), None, 0, 0, orig_next_rip); // vbroadcastss t2, [rsp+64]
                a.emit_vex_op(1, false, l, 0, out_reg, t1, 0x57, Operand::Reg(t2), None, 0, 0, orig_next_rip); // vxorps
            }
        }
        // fmaddsub: vaddsubps (F2 0F D0) / vaddsubpd (66 0F D0)
        6 => {
            let as_pp = if is_pd { 1 } else { 3 };
            a.emit_vex_op(1, false, l, as_pp, out_reg, t1, 0xd0, Operand::Reg(cr), None, delta, 0, orig_next_rip);
        }
        // fmsubadd: negate c, then vaddsubps/pd
        7 => {
            let sign_mem = MemAddr { segment: Segment::Flat, addr32: false, base: Base::Reg(4), index: None, disp: 64, vsib: false };
            if is_pd {
                a.mov_rsp_disp8_imm32(64, 0);
                a.mov_rsp_disp8_imm32(68, 0x8000_0000);
                // If cr == t2, we need sign in a 3rd temp or XOR c in t2! Pick t3 or put sign in out?
                // Actually: vaddsubpd(t1, -c) = -(vaddsubpd(-t1, c))!
                // Wait: even simpler, negate t1 instead! Even: (-t1)-c = -(t1+c); nope, just use cr != t2 or pick t3?
                // Just negate t1? No, fmsubadd is even: t1+c, odd: t1-c = -((-t1)-c, (-t1)+c) = -vaddsub(-t1, c)!
                // Wait: negate c directly into t2 if cr != t2; if cr == t2, compute with t3! Let's check:
                let Some(t3) = pick_ymm(used_ymm | (1u16 << t1) | (1u16 << t2)) else { return false };
                // Easier: only 1 site in the entire game (`vfmsubadd231ps: 1`), so just fall back if cr == t2!
                if cr == t2 { let _ = t3; return false; }
                if l {
                    a.emit_vex_op(2, false, true, 1, t2, 0, 0x19, Operand::Mem(sign_mem), None, 0, 0, orig_next_rip);
                } else {
                    a.emit_vex_op(1, false, false, 3, t2, 0, 0x12, Operand::Mem(sign_mem), None, 0, 0, orig_next_rip);
                }
                a.emit_vex_op(1, false, l, 1, t2, cr, 0x57, Operand::Reg(t2), None, 0, 0, orig_next_rip);
                a.emit_vex_op(1, false, l, 1, out_reg, t1, 0xd0, Operand::Reg(t2), None, 0, 0, orig_next_rip);
            } else {
                if cr == t2 { return false; }
                a.mov_rsp_disp8_imm32(64, 0x8000_0000);
                a.emit_vex_op(2, false, l, 1, t2, 0, 0x18, Operand::Mem(sign_mem), None, 0, 0, orig_next_rip);
                a.emit_vex_op(1, false, l, 0, t2, cr, 0x57, Operand::Reg(t2), None, 0, 0, orig_next_rip);
                a.emit_vex_op(1, false, l, 3, out_reg, t1, 0xd0, Operand::Reg(t2), None, 0, 0, orig_next_rip);
            }
        }
        _ => return false,
    }

    if is_scalar {
        // Merge low lane of t1 into dst preserving dst[127:32/64] and zeroing dst[255:128]!
        // vmovss dst, dst, t1 (F3 0F 10) / vmovsd dst, dst, t1 (F2 0F 10)
        a.emit_vex_op(1, false, false, fp_pp, v.reg, v.reg, 0x10, Operand::Reg(t1), None, delta, 0, orig_next_rip);
    }

    a.vmovdqu_load_ymm(t2, 32);
    a.vmovdqu_load_ymm(t1, 0);
    a.add_rsp_imm8(frame);
    true
}

fn is_two_lane_binary_avx2(v: VexInsn) -> bool {
    if !v.l {
        return false;
    }
    match (v.map, v.pp, v.opcode) {
        (1, 1, 0x60..=0x6d | 0x74..=0x76 | 0xd4..=0xd5 | 0xd8..=0xdf | 0xe0 | 0xe3..=0xe5 | 0xe8..=0xef | 0xf4..=0xf6 | 0xf8..=0xfe) => true,
        (2, 1, 0x00..=0x0b | 0x28..=0x29 | 0x2b | 0x37..=0x40) => true,
        (3, 1, 0x0e | 0x0f | 0x42) => true,
        _ => false,
    }
}

fn is_two_lane_unary_avx2(v: VexInsn) -> bool {
    if !v.l {
        return false;
    }
    match (v.map, v.pp, v.opcode) {
        (1, 1 | 2 | 3, 0x70) => true,        // vpshufd / vpshufhw / vpshuflw
        (2, 1, 0x1c | 0x1d | 0x1e) => true,  // vpabsb / vpabsw / vpabsd
        _ => false,
    }
}

fn emit_avx2_stub(a: &mut Asm, v: VexInsn, orig_next_rip: u64) -> bool {
    // 1. VPERMQ (0x00) / VPERMPD (0x01) — #1 hottest AVX2!
    if v.l && v.map == 3 && v.pp == 1 && matches!(v.opcode, 0x00 | 0x01) {
        let Some(imm) = v.imm8 else { return false };
        match v.rm {
            Operand::Reg(src) => {
                let g = 0u8; // rax saved at [rsp+64]
                a.sub_rsp_imm8(72);
                a.mov_rsp_disp8_r(64, g, true);
                a.vmovdqu_save_ymm(0, src); // [rsp+0..32] = src
                for i in 0..4u8 {
                    let sel = (imm >> (i * 2)) & 3;
                    a.mov_r_rsp_disp8(g, (sel * 8) as i8, true);
                    a.mov_rsp_disp8_r((32 + i * 8) as i8, g, true);
                }
                a.vmovdqu_load_ymm(v.reg, 32);
                a.mov_r_rsp_disp8(g, 64, true);
                a.add_rsp_imm8(72);
                return true;
            }
            Operand::Mem(m) => {
                let Some(g) = pick_gpr(mem_gpr_mask(&m)) else { return false };
                a.sub_rsp_imm8(40);
                a.mov_rsp_disp8_r(32, g, true); // delta = 40
                for i in 0..4u8 {
                    let sel = i32::from((imm >> (i * 2)) & 3);
                    if m.segment == Segment::Gs { a.buf.push(0x65); }
                    let (x, b) = Asm::mem_xb(&m);
                    a.rex(true, g, x, b, false);
                    a.buf.push(0x8b);
                    if !a.emit_mem_modrm(g, &m, 40, sel * 8, orig_next_rip, 0) {
                        return false;
                    }
                    a.mov_rsp_disp8_r((i * 8) as i8, g, true);
                }
                a.vmovdqu_load_ymm(v.reg, 0);
                a.mov_r_rsp_disp8(g, 32, true);
                a.add_rsp_imm8(40);
                return true;
            }
        }
    }

    // 1b. VPERMD (0F38 36) / VPERMPS (0F38 16) (256-bit cross-lane dword permute)
    if v.l && v.map == 2 && v.pp == 1 && matches!(v.opcode, 0x16 | 0x36) {
        let forbidden = match v.rm {
            Operand::Reg(_) => 1u16 << 4,
            Operand::Mem(m) => mem_gpr_mask(&m),
        };
        let Some(g1) = pick_gpr(forbidden) else { return false };
        let Some(g2) = pick_gpr(forbidden | (1u16 << g1)) else { return false };
        a.pushfq();       // +8
        a.push_r64(g1);   // +16
        a.push_r64(g2);   // +24
        a.sub_rsp_imm8(96); // delta = 120: [0..32]=src2, [32..64]=idx, [64..96]=out
        match v.rm {
            Operand::Reg(s) => a.vmovdqu_save_ymm(0, s),
            Operand::Mem(m) => {
                for q in 0..4i32 {
                    if m.segment == Segment::Gs { a.buf.push(0x65); }
                    let (x, b) = Asm::mem_xb(&m);
                    a.rex(true, g1, x, b, false);
                    a.buf.push(0x8b);
                    if !a.emit_mem_modrm(g1, &m, 120, q * 8, orig_next_rip, 0) {
                        return false;
                    }
                    a.mov_rsp_disp8_r((q * 8) as i8, g1, true);
                }
            }
        }
        a.vmovdqu_save_ymm(32, v.vvvv);
        for i in 0..8u8 {
            a.mov_r_rsp_disp8(g1, (32 + i * 4) as i8, false);
            a.and_r32_imm32(g1, 7);
            a.mov_r32_rsp_idx4(g2, g1);
            a.mov_rsp_disp8_r((64 + i * 4) as i8, g2, false);
        }
        a.vmovdqu_load_ymm(v.reg, 64);
        a.add_rsp_imm8(96);
        a.pop_r64(g2);
        a.pop_r64(g1);
        a.popfq();
        return true;
    }

    // 1c. Variable shifts: VPSRLVD/Q (0F38 45), VPSRAVD (0F38 46), VPSLLVD/Q (0F38 47)
    if v.map == 2 && v.pp == 1 && matches!(v.opcode, 0x45 | 0x46 | 0x47) {
        let w64 = v.w && v.opcode != 0x46;
        let vec_bytes: i32 = if v.l { 32 } else { 16 };
        let elem: i32 = if w64 { 8 } else { 4 };
        let lanes = vec_bytes / elem;
        let forbidden = (1u16 << 4)
            | (1u16 << 1 /* RCX */)
            | match v.rm {
                Operand::Reg(_) => 0,
                Operand::Mem(m) => mem_gpr_mask(&m),
            };
        let Some(g1) = pick_gpr(forbidden) else { return false };
        let Some(g2) = pick_gpr(forbidden | (1u16 << g1)) else { return false };
        a.pushfq();         // +8
        a.push_r64(1);      // +16 (RCX)
        a.push_r64(g1);     // +24
        a.push_r64(g2);     // +32
        a.sub_rsp_imm8(64); // delta = 96: [0..32]=src/out, [32..64]=cnt
        a.vmovdqu_save_ymm(0, v.vvvv);
        match v.rm {
            Operand::Reg(s) => a.vmovdqu_save_ymm(32, s),
            Operand::Mem(m) => {
                for q in 0..(vec_bytes / 8) {
                    if m.segment == Segment::Gs { a.buf.push(0x65); }
                    let (x, b) = Asm::mem_xb(&m);
                    a.rex(true, g1, x, b, false);
                    a.buf.push(0x8b);
                    if !a.emit_mem_modrm(g1, &m, 96, q * 8, orig_next_rip, 0) {
                        return false;
                    }
                    a.mov_rsp_disp8_r((32 + q * 8) as i8, g1, true);
                }
            }
        }
        for i in 0..lanes {
            let off = (i * elem) as i8;
            a.mov_r_rsp_disp8(g1, off, w64);
            a.mov_r_rsp_disp8(1, 32 + off, w64);
            if v.opcode == 0x46 {
                // VPSRAVD: clamp count to 31
                a.mov_r32_imm32(g2, 31);
                a.cmp_r_imm8(1, 31, false);
                a.cmovcc_r_r(0x47 /* cmova */, 1, g2, false);
                a.shift_r_cl(7 /* sar */, g1, false);
            } else {
                // VPSLLV / VPSRLV: shift then zero if cnt >= bits
                let ext = if v.opcode == 0x47 { 4 /* shl */ } else { 5 /* shr */ };
                a.shift_r_cl(ext, g1, w64);
                a.xor_r_r(g2, g2, false);
                a.cmp_r_imm8(1, if w64 { 64 } else { 32 }, w64);
                a.cmovcc_r_r(0x43 /* cmovae */, g1, g2, w64);
            }
            a.mov_rsp_disp8_r(off, g1, w64);
        }
        if v.l {
            a.vmovdqu_load_ymm(v.reg, 0);
        } else {
            a.vmovdqu_load_xmm(v.reg, 0);
        }
        a.add_rsp_imm8(64);
        a.pop_r64(g2);
        a.pop_r64(g1);
        a.pop_r64(1);
        a.popfq();
        return true;
    }

    // 2. Broadcasts (vpbroadcastb/w/d/q, vbroadcastss/sd, vbroadcasti128)
    if v.map == 2 && v.pp == 1 && matches!(v.opcode, 0x18 | 0x19 | 0x58 | 0x59 | 0x5a | 0x78 | 0x79) {
        let d = v.reg;
        match v.opcode {
            // vbroadcastss / vpbroadcastd from xmm_s (reg)
            0x18 | 0x58 => {
                match v.rm {
                    Operand::Reg(s) => {
                        // vshufps xmm_d, xmm_s, xmm_s, 0 (VEX3 works for all 0..15!)
                        a.emit_vex_op(1, false, false, 0, d, s, 0xc6, Operand::Reg(s), Some(0), 0, 0, orig_next_rip);
                        if v.l {
                            a.vinsertf128_r(d, d, d, 1);
                        }
                        return true;
                    }
                    Operand::Mem(m) => {
                        // vbroadcastss d, [mem] is native AVX1!
                        return a.emit_vex_op(2, false, v.l, 1, d, 0, 0x18, Operand::Mem(m), None, 0, 0, orig_next_rip);
                    }
                }
            }
            // vbroadcastsd / vpbroadcastq
            0x19 | 0x59 => {
                match v.rm {
                    Operand::Reg(s) => {
                        // vmovddup xmm_d, xmm_s (VEX.128.F2.0F 12)
                        a.emit_vex_op(1, false, false, 3, d, 0, 0x12, Operand::Reg(s), None, 0, 0, orig_next_rip);
                        if v.l {
                            a.vinsertf128_r(d, d, d, 1);
                        }
                        return true;
                    }
                    Operand::Mem(m) => {
                        if v.l {
                            // vbroadcastsd ymm_d, [mem] is native AVX1!
                            return a.emit_vex_op(2, false, true, 1, d, 0, 0x19, Operand::Mem(m), None, 0, 0, orig_next_rip);
                        }
                        // vmovddup xmm_d, [mem] is native AVX1!
                        return a.emit_vex_op(1, false, false, 3, d, 0, 0x12, Operand::Mem(m), None, 0, 0, orig_next_rip);
                    }
                }
            }
            // vbroadcasti128 ymm_d, m128 -> vbroadcastf128 (0F38 1A) is native AVX1!
            0x5a if v.l => {
                return a.emit_vex_op(2, false, true, 1, d, 0, 0x1a, v.rm, None, 0, 0, orig_next_rip);
            }
            // vpbroadcastw
            0x79 => {
                match v.rm {
                    Operand::Reg(s) => {
                        // vpshuflw xmm_d, xmm_s, 0 (F2 0F 70) + vpshufd xmm_d, xmm_d, 0 (66 0F 70)
                        a.emit_vex_op(1, false, false, 3, d, 0, 0x70, Operand::Reg(s), Some(0), 0, 0, orig_next_rip);
                        a.emit_vex_op(1, false, false, 1, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        if v.l { a.vinsertf128_r(d, d, d, 1); }
                        return true;
                    }
                    Operand::Mem(m) => {
                        let Some(g) = pick_gpr(mem_gpr_mask(&m)) else { return false };
                        a.push_r64(g); // delta = 8
                        if !a.movzx_r32_mem(g, &m, true, 8, orig_next_rip) { return false; }
                        // vmovd xmm_d, g32 (66 0F 6E)
                        a.emit_vex_op(1, false, false, 1, d, 0, 0x6e, Operand::Reg(g), None, 8, 0, orig_next_rip);
                        a.pop_r64(g);
                        a.emit_vex_op(1, false, false, 3, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        a.emit_vex_op(1, false, false, 1, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        if v.l { a.vinsertf128_r(d, d, d, 1); }
                        return true;
                    }
                }
            }
            // vpbroadcastb
            0x78 => {
                match v.rm {
                    Operand::Reg(s) => {
                        // vpunpcklbw xmm_d, xmm_s, xmm_s (66 0F 60) -> vpshuflw -> vpshufd
                        a.emit_vex_op(1, false, false, 1, d, s, 0x60, Operand::Reg(s), None, 0, 0, orig_next_rip);
                        a.emit_vex_op(1, false, false, 3, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        a.emit_vex_op(1, false, false, 1, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        if v.l { a.vinsertf128_r(d, d, d, 1); }
                        return true;
                    }
                    Operand::Mem(m) => {
                        let Some(g) = pick_gpr(mem_gpr_mask(&m)) else { return false };
                        a.push_r64(g); // delta = 8
                        if !a.movzx_r32_mem(g, &m, false, 8, orig_next_rip) { return false; }
                        a.emit_vex_op(1, false, false, 1, d, 0, 0x6e, Operand::Reg(g), None, 8, 0, orig_next_rip);
                        a.pop_r64(g);
                        a.emit_vex_op(1, false, false, 1, d, d, 0x60, Operand::Reg(d), None, 0, 0, orig_next_rip);
                        a.emit_vex_op(1, false, false, 3, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        a.emit_vex_op(1, false, false, 1, d, 0, 0x70, Operand::Reg(d), Some(0), 0, 0, orig_next_rip);
                        if v.l { a.vinsertf128_r(d, d, d, 1); }
                        return true;
                    }
                }
            }
            _ => {}
        }
    }

    // 3. VPMOVSX* / VPMOVZX* (256-bit, 0F38 20..25 / 30..35)
    if v.l && v.map == 2 && v.pp == 1 && matches!(v.opcode, 0x20..=0x25 | 0x30..=0x35) {
        let half_bytes: i32 = match v.opcode & 0x0f {
            0 | 3 | 5 => 8, // bw, wd, dq (16B total -> 8B per lane)
            1 | 4 => 4,     // bd, wq     (8B total -> 4B per lane)
            2 => 2,         // bq         (4B total -> 2B per lane)
            _ => return false,
        };
        let mut used = 1u16 << v.reg;
        if let Operand::Reg(s) = v.rm { used |= 1u16 << s; }
        let Some(t) = pick_ymm(used) else { return false };
        a.sub_rsp_imm8(32);
        a.vmovdqu_save_ymm(0, t); // delta = 32
        match v.rm {
            Operand::Reg(s) => {
                // vpsrldq xmm_t, xmm_s, half_bytes (66 0F 73 /3 ib)
                a.emit_vex_op(1, false, false, 1, 3, t, 0x73, Operand::Reg(s), Some(half_bytes as u8), 32, 0, orig_next_rip);
                // high lane: native 128-bit vpmovsx*/zx* xmm_t, xmm_t
                a.emit_vex_op(2, false, false, 1, t, 0, v.opcode, Operand::Reg(t), None, 32, 0, orig_next_rip);
                // low lane: native 128-bit vpmovsx*/zx* xmm_d, xmm_s
                a.emit_vex_op(2, false, false, 1, v.reg, 0, v.opcode, Operand::Reg(s), None, 32, 0, orig_next_rip);
            }
            Operand::Mem(m) => {
                if !a.emit_vex_op(2, false, false, 1, t, 0, v.opcode, Operand::Mem(m), None, 32, half_bytes, orig_next_rip) {
                    return false;
                }
                if !a.emit_vex_op(2, false, false, 1, v.reg, 0, v.opcode, Operand::Mem(m), None, 32, 0, orig_next_rip) {
                    return false;
                }
            }
        }
        a.vinsertf128_r(v.reg, v.reg, t, 1);
        a.vmovdqu_load_ymm(t, 0);
        a.add_rsp_imm8(32);
        return true;
    }

    // 4. VPMOVMSKB r32, ymm (66 0F D7, L=1)
    if v.l && v.map == 1 && v.pp == 1 && v.opcode == 0xd7 {
        let Operand::Reg(src) = v.rm else { return false };
        if v.reg == 4 { return false; }
        let Some(t) = pick_ymm(1u16 << src) else { return false };
        let Some(g) = pick_gpr((1u16 << 4) | (1u16 << v.reg)) else { return false };
        a.pushfq();
        a.push_r64(g);
        a.sub_rsp_imm8(32);
        a.vmovdqu_save_ymm(0, t);
        a.vextractf128_r(t, src, 1);
        a.emit_vex_op(1, false, false, 1, g, 0, 0xd7, Operand::Reg(t), None, 0, 0, orig_next_rip);
        a.shift_r_imm8(4 /* shl */, g, 16, false);
        a.emit_vex_op(1, false, false, 1, v.reg, 0, 0xd7, Operand::Reg(src), None, 0, 0, orig_next_rip);
        a.or_r_r(v.reg, g, false);
        a.vmovdqu_load_ymm(t, 0);
        a.add_rsp_imm8(32);
        a.pop_r64(g);
        a.popfq();
        return true;
    }

    // 5. Immediate shifts (66 0F 71/72/73, L=1): dst = vvvv, src = rm reg, ext = reg&7
    if v.l && v.map == 1 && v.pp == 1 && matches!(v.opcode, 0x71 | 0x72 | 0x73) {
        let Operand::Reg(src) = v.rm else { return false };
        let Some(imm) = v.imm8 else { return false };
        let ext = v.reg & 7;
        let dst = v.vvvv;
        let Some(t) = pick_ymm((1u16 << dst) | (1u16 << src)) else { return false };
        a.sub_rsp_imm8(32);
        a.vmovdqu_save_ymm(0, t);
        a.vextractf128_r(t, src, 1);
        a.emit_vex_op(1, false, false, 1, ext, t, v.opcode, Operand::Reg(t), Some(imm), 32, 0, orig_next_rip);
        a.emit_vex_op(1, false, false, 1, ext, dst, v.opcode, Operand::Reg(src), Some(imm), 32, 0, orig_next_rip);
        a.vinsertf128_r(dst, dst, t, 1);
        a.vmovdqu_load_ymm(t, 0);
        a.add_rsp_imm8(32);
        return true;
    }

    // 6. Shifts by XMM/m128 count (66 0F D1..D3, E1..E2, F1..F3, L=1): rm is 128-bit!
    if v.l && v.map == 1 && v.pp == 1 && matches!(v.opcode, 0xd1..=0xd3 | 0xe1..=0xe2 | 0xf1..=0xf3) {
        let mut used = (1u16 << v.reg) | (1u16 << v.vvvv);
        if let Operand::Reg(s) = v.rm { used |= 1u16 << s; }
        let Some(t) = pick_ymm(used) else { return false };
        a.sub_rsp_imm8(32);
        a.vmovdqu_save_ymm(0, t); // delta = 32
        a.vextractf128_r(t, v.vvvv, 1);
        if !a.emit_vex_op(1, false, false, 1, t, t, v.opcode, v.rm, None, 32, 0, orig_next_rip) {
            return false;
        }
        if !a.emit_vex_op(1, false, false, 1, v.reg, v.vvvv, v.opcode, v.rm, None, 32, 0, orig_next_rip) {
            return false;
        }
        a.vinsertf128_r(v.reg, v.reg, t, 1);
        a.vmovdqu_load_ymm(t, 0);
        a.add_rsp_imm8(32);
        return true;
    }

    // 7. Two-lane unary 256-bit integer ops (vpshufd/hw/lw, vpabsb/w/d)
    if is_two_lane_unary_avx2(v) {
        let mut used = 1u16 << v.reg;
        if let Operand::Reg(s) = v.rm { used |= 1u16 << s; }
        let Some(t) = pick_ymm(used) else { return false };
        a.sub_rsp_imm8(32);
        a.vmovdqu_save_ymm(0, t); // delta = 32
        match v.rm {
            Operand::Reg(s) => {
                a.vextractf128_r(t, s, 1);
                a.emit_vex_op(v.map, false, false, v.pp, t, 0, v.opcode, Operand::Reg(t), v.imm8, 32, 0, orig_next_rip);
                a.emit_vex_op(v.map, false, false, v.pp, v.reg, 0, v.opcode, Operand::Reg(s), v.imm8, 32, 0, orig_next_rip);
            }
            Operand::Mem(m) => {
                if !a.emit_vex_op(v.map, false, false, v.pp, t, 0, v.opcode, Operand::Mem(m), v.imm8, 32, 16, orig_next_rip) {
                    return false;
                }
                if !a.emit_vex_op(v.map, false, false, v.pp, v.reg, 0, v.opcode, Operand::Mem(m), v.imm8, 32, 0, orig_next_rip) {
                    return false;
                }
            }
        }
        a.vinsertf128_r(v.reg, v.reg, t, 1);
        a.vmovdqu_load_ymm(t, 0);
        a.add_rsp_imm8(32);
        return true;
    }

    // 8. VPBLENDVB (66 0F3A 4C, L=1, 4th register is4 = imm8 >> 4)
    if v.l && v.map == 3 && v.pp == 1 && v.opcode == 0x4c {
        let Some(imm) = v.imm8 else { return false };
        let mask_r = (imm >> 4) & 15;
        let mut used = (1u16 << v.reg) | (1u16 << v.vvvv) | (1u16 << mask_r);
        if let Operand::Reg(s) = v.rm { used |= 1u16 << s; }
        let Some(t1) = pick_ymm(used) else { return false };
        let Some(t2) = pick_ymm(used | (1u16 << t1)) else { return false };
        let Some(t3) = pick_ymm(used | (1u16 << t1) | (1u16 << t2)) else { return false };
        a.sub_rsp_imm8(96);
        a.vmovdqu_save_ymm(0, t1);
        a.vmovdqu_save_ymm(32, t2);
        a.vmovdqu_save_ymm(64, t3); // delta = 96
        a.vextractf128_r(t1, v.vvvv, 1);
        a.vextractf128_r(t3, mask_r, 1);
        let hi_rm = match v.rm {
            Operand::Reg(s) => {
                a.vextractf128_r(t2, s, 1);
                Operand::Reg(t2)
            }
            Operand::Mem(m) => {
                if !a.emit_vex_op(1, false, false, 2, t2, 0, 0x6f, Operand::Mem(m), None, 96, 16, orig_next_rip) {
                    return false;
                }
                Operand::Reg(t2)
            }
        };
        a.emit_vex_op(3, false, false, 1, t1, t1, 0x4c, hi_rm, Some(t3 << 4), 96, 0, orig_next_rip);
        if !a.emit_vex_op(3, false, false, 1, v.reg, v.vvvv, 0x4c, v.rm, Some(mask_r << 4), 96, 0, orig_next_rip) {
            return false;
        }
        a.vinsertf128_r(v.reg, v.reg, t1, 1);
        a.vmovdqu_load_ymm(t3, 64);
        a.vmovdqu_load_ymm(t2, 32);
        a.vmovdqu_load_ymm(t1, 0);
        a.add_rsp_imm8(96);
        return true;
    }

    // 9. Generic 2-lane binary 256-bit integer splitter (~65 AVX2 mnemonics!)
    if is_two_lane_binary_avx2(v) {
        let mut used = (1u16 << v.reg) | (1u16 << v.vvvv);
        if let Operand::Reg(s) = v.rm { used |= 1u16 << s; }
        let Some(t1) = pick_ymm(used) else { return false };
        let Some(t2) = pick_ymm(used | (1u16 << t1)) else { return false };
        a.sub_rsp_imm8(64);
        a.vmovdqu_save_ymm(0, t1);
        a.vmovdqu_save_ymm(32, t2); // delta = 64
        // High lane FIRST (safe when dst == vvvv or dst == rm!)
        a.vextractf128_r(t1, v.vvvv, 1);
        match v.rm {
            Operand::Reg(s) => {
                a.vextractf128_r(t2, s, 1);
                a.emit_vex_op(v.map, false, false, v.pp, t1, t1, v.opcode, Operand::Reg(t2), v.imm8, 64, 0, orig_next_rip);
            }
            Operand::Mem(m) => {
                // vmovdqu xmm_t2, [mem + 16] (F3 0F 6F) — unaligned safe!
                if !a.emit_vex_op(1, false, false, 2, t2, 0, 0x6f, Operand::Mem(m), None, 64, 16, orig_next_rip) {
                    return false;
                }
                a.emit_vex_op(v.map, false, false, v.pp, t1, t1, v.opcode, Operand::Reg(t2), v.imm8, 64, 0, orig_next_rip);
            }
        }
        // Low lane directly into xmm_dst!
        match v.rm {
            Operand::Reg(s) => {
                a.emit_vex_op(v.map, false, false, v.pp, v.reg, v.vvvv, v.opcode, Operand::Reg(s), v.imm8, 64, 0, orig_next_rip);
            }
            Operand::Mem(m) => {
                // Load unaligned 128-bit into t2 first, because legacy 128-bit memory operands
                // in AVX1 (VEX.128) are unaligned-safe, EXCEPT some assemblers; actually VEX-encoded
                // 128-bit memory operands NEVER require 16-byte alignment on x86! So direct mem is 100% safe!
                if !a.emit_vex_op(v.map, false, false, v.pp, v.reg, v.vvvv, v.opcode, Operand::Mem(m), v.imm8, 64, 0, orig_next_rip) {
                    return false;
                }
            }
        }
        a.vinsertf128_r(v.reg, v.reg, t1, 1);
        a.vmovdqu_load_ymm(t2, 32);
        a.vmovdqu_load_ymm(t1, 0);
        a.add_rsp_imm8(64);
        return true;
    }

    false
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::ivybridge_emu::{CpuState, Memory, emulate_decoded};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };

    #[repr(C, align(32))]
    struct HarnessState {
        ymm: [[u8; 32]; 16],
        regs: [u64; 16],
        eflags: u64,
        _pad: u64,
    }

    struct RawMem;
    impl Memory for RawMem {
        fn read(&self, addr: u64, out: &mut [u8]) -> bool {
            unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len()) };
            true
        }
        fn write(&mut self, addr: u64, data: &[u8]) -> bool {
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len()) };
            true
        }
    }

    /// Runs a generated stub directly on this real Xeon CPU inside a full register
    /// harness (loading/saving RAX..R15, EFLAGS, YMM0..YMM15!) and compares
    /// bit-for-bit against the Tier-1 emulator oracle!
    fn run_stub_on_hardware(
        stub_builder: impl FnOnce(usize, usize) -> Vec<u8>,
        orig_len: usize,
        initial: &HarnessState,
    ) -> HarnessState {
        unsafe {
            let page = VirtualAlloc(
                std::ptr::null(),
                64 * 1024,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            ) as *mut u8;
            assert!(!page.is_null());

            // Layout on `page`:
            // 0x0000: trampoline wrapper `extern "system" fn(*mut HarnessState)`
            // 0x1000: "original site" (`E9 rel32` to stub at 0x2000, followed by epilogue jump at 0x1000 + orig_len)
            // 0x2000: generated native stub (jumps back to 0x1000 + orig_len)
            let site_addr = page as usize + 0x1000;
            let stub_addr = page as usize + 0x2000;
            let ret_addr = site_addr + orig_len;

            let stub = stub_builder(site_addr, stub_addr);
            std::ptr::copy_nonoverlapping(stub.as_ptr(), stub_addr as *mut u8, stub.len());

            // Patch E9 rel32 at site_addr -> stub_addr
            let jmp = crate::console_insn::jump(site_addr, stub_addr).unwrap();
            std::ptr::copy_nonoverlapping(jmp.as_ptr(), site_addr as *mut u8, 5);

            // Build epilogue at ret_addr that stores all regs, flags, YMMs back into HarnessState
            // using a fixed global pointer stored at page + 0x0f00!
            let state_ptr_slot = page as usize + 0x0f00;
            let saved_rsp_slot = page as usize + 0x0f08;
            let mut ep = Vec::<u8>::new();
            // Save flags + r15 briefly on stack, load state ptr into r15, save all!
            // Actually even cleaner: harness saves callee-saved regs + state_ptr on stack,
            // runs site_addr (with stack 16-byte aligned!), and at ret_addr we restore!
            // Pushfq, push rax, mov rax, [rip -> state_ptr_slot]
            ep.push(0x9c); // pushfq
            ep.push(0x50); // push rax
            // mov rax, qword ptr [rip + disp]
            let disp_pos = ep.len() + 3;
            ep.extend_from_slice(&[0x48, 0x8b, 0x05, 0, 0, 0, 0]);
            let rel = (state_ptr_slot as i64) - (ret_addr as i64 + disp_pos as i64 + 4);
            ep[disp_pos..disp_pos + 4].copy_from_slice(&(rel as i32).to_le_bytes());

            // Save YMM0..15 to [rax + i*32]
            for i in 0u8..16 {
                let b1 = (if i < 8 { 0x80 } else { 0 }) | 0x40 | 0x20 | 1;
                let b2 = 0x7e; // W=0, vvvv=1111, L=1, pp=F3
                let off = i32::from(i) * 32;
                ep.extend_from_slice(&[0xc4, b1, b2, 0x7f, 0x80 | ((i & 7) << 3)]);
                ep.extend_from_slice(&off.to_le_bytes());
            }
            // Save GPRs 1..15 to [rax + 512 + i*8]
            for i in 1u8..16 {
                let off = 512 + i32::from(i) * 8;
                let rex = 0x48 | if i >= 8 { 4 } else { 0 };
                ep.extend_from_slice(&[rex, 0x89, 0x80 | ((i & 7) << 3)]);
                ep.extend_from_slice(&off.to_le_bytes());
            }
            // Pop original rax -> [rax + 512 + 0], pop original eflags -> [rax + 512 + 128]
            ep.push(0x59); // pop rcx (orig rax)
            ep.extend_from_slice(&[0x48, 0x89, 0x88]);
            ep.extend_from_slice(&512i32.to_le_bytes());
            ep.push(0x59); // pop rcx (orig eflags)
            ep.extend_from_slice(&[0x48, 0x89, 0x88]);
            ep.extend_from_slice(&(512i32 + 128).to_le_bytes());
            // Adjust saved RSP (+0 since we popped both rax and eflags? Wait: RSP was saved BEFORE popping rax & eflags, so add 16!)
            ep.extend_from_slice(&[0x48, 0x83, 0x80]);
            ep.extend_from_slice(&(512i32 + 4 * 8).to_le_bytes());
            ep.push(16);
            // Restore host RSP from saved_rsp_slot
            let disp_pos2 = ep.len() + 3;
            ep.extend_from_slice(&[0x48, 0x8b, 0x25, 0, 0, 0, 0]);
            let rel2 = (saved_rsp_slot as i64) - (ret_addr as i64 + disp_pos2 as i64 + 4);
            ep[disp_pos2..disp_pos2 + 4].copy_from_slice(&(rel2 as i32).to_le_bytes());
            // vzeroupper; pop callee-saved; ret
            ep.extend_from_slice(&[0xc5, 0xf8, 0x77]);
            for &r in &[15u8, 14, 13, 12, 7, 6, 5, 3] {
                if r >= 8 { ep.push(0x41); }
                ep.push(0x58 | (r & 7));
            }
            ep.push(0xc3);
            std::ptr::copy_nonoverlapping(ep.as_ptr(), ret_addr as *mut u8, ep.len());

            // Build entry wrapper at page + 0x0000: rcx = *mut HarnessState
            let mut en = Vec::<u8>::new();
            for &r in &[3u8, 5, 6, 7, 12, 13, 14, 15] {
                if r >= 8 { en.push(0x41); }
                en.push(0x50 | (r & 7));
            }
            // Store rcx -> state_ptr_slot, rsp -> saved_rsp_slot
            let d1 = en.len() + 3;
            en.extend_from_slice(&[0x48, 0x89, 0x0d, 0, 0, 0, 0]);
            let r1 = (state_ptr_slot as i64) - (page as i64 + d1 as i64 + 4);
            en[d1..d1 + 4].copy_from_slice(&(r1 as i32).to_le_bytes());
            let d2 = en.len() + 3;
            en.extend_from_slice(&[0x48, 0x89, 0x25, 0, 0, 0, 0]);
            let r2 = (saved_rsp_slot as i64) - (page as i64 + d2 as i64 + 4);
            en[d2..d2 + 4].copy_from_slice(&(r2 as i32).to_le_bytes());
            // Use rax = rcx as base to load all YMM0..15, flags, GPRs!
            en.extend_from_slice(&[0x48, 0x89, 0xc8]); // mov rax, rcx
            for i in 0u8..16 {
                let b1 = (if i < 8 { 0x80 } else { 0 }) | 0x40 | 0x20 | 1;
                let off = i32::from(i) * 32;
                en.extend_from_slice(&[0xc4, b1, 0x7e, 0x6f, 0x80 | ((i & 7) << 3)]);
                en.extend_from_slice(&off.to_le_bytes());
            }
            // Push initial eflags and initial rax onto current stack
            en.extend_from_slice(&[0xff, 0xb0]);
            en.extend_from_slice(&(512i32 + 128).to_le_bytes());
            en.extend_from_slice(&[0x9d]); // popfq
            for i in 1u8..16 {
                if i == 4 { continue; } // keep real RSP!
                let off = 512 + i32::from(i) * 8;
                let rex = 0x48 | if i >= 8 { 4 } else { 0 };
                en.extend_from_slice(&[rex, 0x8b, 0x80 | ((i & 7) << 3)]);
                en.extend_from_slice(&off.to_le_bytes());
            }
            // Load rax last!
            en.extend_from_slice(&[0x48, 0x8b, 0x80]);
            en.extend_from_slice(&512i32.to_le_bytes());
            // jmp site_addr
            let j_site = crate::console_insn::jump(page as usize + en.len(), site_addr).unwrap();
            en.extend_from_slice(&j_site);
            std::ptr::copy_nonoverlapping(en.as_ptr(), page, en.len());

            let mut out = HarnessState {
                ymm: initial.ymm,
                regs: initial.regs,
                eflags: initial.eflags,
                _pad: 0,
            };
            let run: extern "system" fn(*mut HarnessState) = std::mem::transmute(page);
            run(&mut out);
            VirtualFree(page.cast(), 0, MEM_RELEASE);
            out
        }
    }

    #[test]
    fn differential_test_bitcount_bmi_movbe_fma_avx2_stubs_on_real_cpu() {
        // Scratch memory buffer for memory-operand instructions
        let mut mem_buf = [0u8; 256];
        for (i, b) in mem_buf.iter_mut().enumerate() {
            *b = (i.wrapping_mul(37).wrapping_add(13)) as u8;
        }
        let mem_addr = mem_buf.as_ptr() as u64;

        let mut base_state = HarnessState {
            ymm: [[0u8; 32]; 16],
            regs: [
                0x0123_4567_89ab_cdef, // rax
                0x0000_0000_0000_0804, // rcx (e.g., start=4, len=8)
                0xfedc_ba98_7654_3210, // rdx
                mem_addr,              // rbx -> mem_buf
                0,                     // rsp (real host rsp)
                0x0000_0000_0000_0013, // rbp (shift count / index)
                0x8000_0000_0000_0001, // rsi
                0x0000_0000_0000_0000, // rdi (zero edge case!)
                0xdead_beef_cafe_babe, // r8
                0x0000_0000_0000_0025, // r9 (index >= 32 edge case!)
                0x1122_3344_5566_7788, // r10
                0x99aa_bbcc_ddee_ff00, // r11
                0x0000_0001_0000_0000, // r12 (low 32 = 0!)
                0x7fff_ffff_ffff_ffff, // r13
                0x0000_0000_0000_0008, // r14
                0xaaaa_5555_aaaa_5555, // r15
            ],
            eflags: 0x202,
            _pad: 0,
        };
        for r in 0..16 {
            for b in 0..32 {
                base_state.ymm[r][b] = ((r * 29 + b * 7 + 3) & 0xff) as u8;
            }
        }
        // Nice finite floats in ymm4..ymm7 for FMA tests
        for lane in 0..8usize {
            base_state.ymm[4][lane * 4..lane * 4 + 4].copy_from_slice(&((lane as f32) + 1.5).to_le_bytes());
            base_state.ymm[5][lane * 4..lane * 4 + 4].copy_from_slice(&(2.0f32).to_le_bytes());
            base_state.ymm[6][lane * 4..lane * 4 + 4].copy_from_slice(&((lane as f32) * 0.25 - 1.0).to_le_bytes());
        }

        // 1. LZCNT / TZCNT (reg, zero, 64-bit, 32-bit, 16-bit, mem)
        for (name, bytes) in [
            ("tzcnt_r32_nonzero", &[0xf3u8, 0x0f, 0xbc, 0xc0][..]), // tzcnt eax, eax
            ("tzcnt_r32_zero_hi", &[0xf3, 0x41, 0x0f, 0xbc, 0xc4]), // tzcnt eax, r12d (low32==0!)
            ("tzcnt_r64_zero", &[0xf3, 0x48, 0x0f, 0xbc, 0xc7]),    // tzcnt rax, rdi (0)
            ("lzcnt_r64_msb", &[0xf3, 0x48, 0x0f, 0xbd, 0xc6]),     // lzcnt rax, rsi (msb=1 -> 0, ZF=1)
            ("lzcnt_r64_zero", &[0xf3, 0x48, 0x0f, 0xbd, 0xc7]),    // lzcnt rax, rdi (0 -> 64, CF=1)
            ("lzcnt_r32_mem", &[0xf3, 0x44, 0x0f, 0xbd, 0x43, 0x08]), // lzcnt r8d, [rbx+8]
            ("tzcnt_r16", &[0x66, 0xf3, 0x0f, 0xbc, 0xc6]),         // tzcnt ax, si
        ] {
            let bc = crate::ivybridge_bit_count::decode(bytes).unwrap();
            let pad_nop: Option<&[u8]> = if bytes.len() < 5 { Some(&[0x90]) } else { None };
            let span = bytes.len() + pad_nop.map_or(0, |n| n.len());
            let hw = run_stub_on_hardware(
                |site, stub| build_bitcount_stub(bc, site, stub, pad_nop).unwrap(),
                span,
                &base_state,
            );
            let mut emu_regs = base_state.regs;
            let mut emu_flags = base_state.eflags as u32;
            bc.emulate(&mut emu_regs, &mut emu_flags, 0x1000, |req| {
                let mut buf = [0u8; 8];
                RawMem.read(req.offset, &mut buf[..req.size]);
                Some(u64::from_le_bytes(buf))
            })
            .unwrap();
            for r in 0..16 {
                if r == 4 { continue; }
                assert_eq!(hw.regs[r], emu_regs[r], "{name}: reg {r} mismatch");
            }
            // CF and ZF must match identically!
            assert_eq!(hw.eflags as u32 & 0x41, emu_flags & 0x41, "{name}: CF/ZF mismatch");
        }

        // 2. BMI1, BMI2, MOVBE, AVX2, FMA3 differential tests!
        let cases: &[(&str, &[u8], u32)] = &[
            // (name, bytes, flags_mask_to_check)
            ("shrx_64_r8_r10_rbp", &[0xc4, 0x42, 0xd3, 0xf7, 0xc2], 0x8d5),
            ("shlx_32_rcx_r8_rcx", &[0xc4, 0xc2, 0x71, 0xf7, 0xc8], 0x8d5), // dst==cnt==rcx!
            ("sarx_64_r10_rsi_rbp", &[0xc4, 0x62, 0xd2, 0xf7, 0xd6], 0x8d5),
            ("shrx_64_mem", &[0xc4, 0xe2, 0xd3, 0xf7, 0x43, 0x10], 0x8d5),
            ("rorx_64_r8_r10_13", &[0xc4, 0x43, 0xfb, 0xf0, 0xc2, 13], 0x8d5),
            ("rorx_32_mem", &[0xc4, 0xe3, 0x7b, 0xf0, 0x43, 0x04, 7], 0x8d5),
            ("bzhi_32_lt", &[0xc4, 0xe2, 0x50, 0xf5, 0xc0], 0x8c1),   // bzhi eax, eax, ebp (19 < 32)
            ("bzhi_32_ge", &[0xc4, 0xe2, 0x30, 0xf5, 0xc0], 0x8c1),   // bzhi eax, eax, r9d (37 >= 32 -> CF=1!)
            ("bzhi_64_rcx", &[0xc4, 0xe2, 0xd0, 0xf5, 0xc8], 0x8c1),  // dst==rcx
            ("andn_64", &[0xc4, 0xe2, 0xe8, 0xf2, 0xc0], 0x8c1),      // andn rax, rdx, rax
            ("blsr_64_nz", &[0xc4, 0xe2, 0xb8, 0xf3, 0xce], 0x8c1),   // blsr r8, rsi
            ("blsr_64_z", &[0xc4, 0xe2, 0xb8, 0xf3, 0xcf], 0x8c1),    // blsr r8, rdi (0 -> CF=1)
            ("blsi_64_nz", &[0xc4, 0xe2, 0xb8, 0xf3, 0xde], 0x8c1),   // blsi r8, rsi (CF=1)
            ("blsi_64_z", &[0xc4, 0xe2, 0xb8, 0xf3, 0xdf], 0x8c1),    // blsi r8, rdi (CF=0)
            ("bextr_64", &[0xc4, 0xe2, 0xf0, 0xf7, 0xc0], 0x841),     // bextr rax, rax, rcx (start=4, len=8)
            ("bextr_32_rcx", &[0xc4, 0xc2, 0x70, 0xf7, 0xc8], 0x841), // bextr ecx, r8d, ecx
            ("mulx_64", &[0xc4, 0x42, 0xb3, 0xf6, 0xc2], 0x8d5),      // mulx r8, r9, r10
            ("mulx_64_alias_rdx", &[0xc4, 0xe2, 0xe3, 0xf6, 0xd0], 0x8d5), // mulx rdx, rbx, rax
            ("mulx_32_same_dst", &[0xc4, 0xe2, 0x7b, 0xf6, 0xc2], 0x8d5),  // mulx eax, eax, edx
            ("movbe_64_load", &[0x48, 0x0f, 0x38, 0xf0, 0x43, 0x08], 0x8d5),
            ("vpermq_reg", &[0xc4, 0xe3, 0xfd, 0x00, 0xc1, 0x39], 0x8d5),
            ("vpermq_mem", &[0xc4, 0xe3, 0xfd, 0x00, 0x43, 0x20, 0x93], 0x8d5),
            ("vpackssdw_256", &[0xc5, 0xf5, 0x6b, 0xc2], 0x8d5),
            ("vpackssdw_alias", &[0xc5, 0xfd, 0x6b, 0xc0], 0x8d5),    // dst==src1==src2!
            ("vpcmpgtq_256", &[0xc4, 0xe2, 0x75, 0x37, 0xc2], 0x8d5),
            ("vpcmpeqq_256_mem", &[0xc4, 0xe2, 0x75, 0x29, 0x43, 0x20], 0x8d5),
            ("vpaddq_256", &[0xc5, 0xf5, 0xd4, 0xc2], 0x8d5),
            ("vpshufb_256", &[0xc4, 0xe2, 0x75, 0x00, 0xc2], 0x8d5),
            ("vpslld_256_imm", &[0xc5, 0xfd, 0x72, 0xf1, 0x05], 0x8d5),
            ("vpslld_256_xmm", &[0xc5, 0xf5, 0xf2, 0xc2], 0x8d5),
            ("vpmovmskb_256", &[0xc5, 0xfd, 0xd7, 0xc1], 0x8d5),
            ("vpbroadcastb_256_reg", &[0xc4, 0xe2, 0x7d, 0x78, 0xc1], 0x8d5),
            ("vpbroadcastb_256_mem", &[0xc4, 0xe2, 0x7d, 0x78, 0x43, 0x05], 0x8d5),
            ("vpbroadcastw_256_mem", &[0xc4, 0xe2, 0x7d, 0x79, 0x43, 0x06], 0x8d5),
            ("vpbroadcastq_256_reg", &[0xc4, 0xe2, 0x7d, 0x59, 0xc1], 0x8d5),
            ("vpmovsxbq_256_mem", &[0xc4, 0xe2, 0x7d, 0x22, 0x43, 0x10], 0x8d5),
            ("vpmovzxwd_256_reg", &[0xc4, 0xe2, 0x7d, 0x33, 0xc1], 0x8d5),
            ("vpblendvb_256", &[0xc4, 0xe3, 0x75, 0x4c, 0xc2, 0x30], 0x8d5),
            ("vpermd_256_reg", &[0xc4, 0xe2, 0x75, 0x36, 0xc2], 0x8d5),
            ("vpermps_256_mem", &[0xc4, 0xe2, 0x75, 0x16, 0x43, 0x20], 0x8d5),
            ("vpsllvd_256_reg", &[0xc4, 0xe2, 0x75, 0x47, 0xc2], 0x8d5),
            ("vpsrlvd_128_mem", &[0xc4, 0xe2, 0x71, 0x45, 0x43, 0x10], 0x8d5),
            ("vpsllvq_256_reg", &[0xc4, 0xe2, 0xf5, 0x47, 0xc2], 0x8d5),
            ("vpsrlvq_256_reg", &[0xc4, 0xe2, 0xf5, 0x45, 0xc2], 0x8d5),
            ("vpsravd_256_reg", &[0xc4, 0xe2, 0x75, 0x46, 0xc2], 0x8d5),
            // Exact-representable FMA3 (powers of 2 -> 0 ULP difference!)
            ("vfmadd213ps_256", &[0xc4, 0xe2, 0x55, 0xa8, 0xe6], 0x8d5), // ymm4 = ymm5*ymm4 + ymm6
            ("vfnmadd231ss", &[0xc4, 0xe2, 0x51, 0xbd, 0xe6], 0x8d5),    // xmm4 = -xmm5*xmm6 + xmm4
            ("vfnmsub213ps_256", &[0xc4, 0xe2, 0x55, 0xae, 0xe6], 0x8d5),// ymm4 = -ymm5*ymm4 - ymm6
        ];

        for &(name, bytes, flag_mask) in cases {
            let pad_nop: Option<&[u8]> = if bytes.len() < 5 { Some(&[0x90]) } else { None };
            let span = bytes.len() + pad_nop.map_or(0, |n| n.len());
            // Run with BOTH all arithmetic flags cleared (0x202) and all set (0x202 | 0x8d5)
            // to guarantee flag-preserving stubs never clobber a single EFLAGS bit!
            for init_flags in [0x202u64, 0x202 | 0x8d5] {
                let test_state = HarnessState {
                    ymm: base_state.ymm,
                    regs: base_state.regs,
                    eflags: init_flags,
                    _pad: 0,
                };
                let hw = run_stub_on_hardware(
                    |site, stub| build_insn_stub(bytes, site, stub, pad_nop).unwrap_or_else(|| panic!("failed to build stub for {name}")),
                    span,
                    &test_state,
                );
                let mut emu = CpuState {
                    regs: test_state.regs,
                    eflags: init_flags as u32,
                    rip: 0x1000,
                    ymm: test_state.ymm,
                    ymm_dirty: 0,
                };
                let decoded = crate::ivybridge_x86::decode(bytes).unwrap();
                let mut mem = RawMem;
                assert!(emulate_decoded(decoded, &mut emu, &mut mem, 0), "{name}: emu failed");
                for r in 0..16 {
                    if r == 4 { continue; }
                    assert_eq!(hw.regs[r], emu.regs[r], "{name} (flags={init_flags:#x}): GPR {r} mismatch (hw={:#x} emu={:#x})", hw.regs[r], emu.regs[r]);
                }
                for y in 0..16 {
                    assert_eq!(hw.ymm[y], emu.ymm[y], "{name} (flags={init_flags:#x}): YMM{y} mismatch");
                }
                assert_eq!(
                    hw.eflags as u32 & flag_mask,
                    emu.eflags & flag_mask,
                    "{name} (flags={init_flags:#x}): EFLAGS mismatch (hw={:#x} emu={:#x} mask={:#x})",
                    hw.eflags,
                    emu.eflags,
                    flag_mask
                );
            }
        }
    }
}
