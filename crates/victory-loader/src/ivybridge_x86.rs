//! Minimal, exact x86-64 decoder for VEX (AVX2, FMA3, BMI1, BMI2) and MOVBE
//! instructions used by both the Tier-1 VEH emulator and Tier-2 load-time
//! native Ivy Bridge stub emitter.

use crate::ivybridge_bit_count::Segment;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Zero,
    Reg(u8),
    RipRel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemAddr {
    pub segment: Segment,
    pub addr32: bool,
    pub base: Base,
    pub index: Option<(u8, u8)>, // (reg 0..15, scale shift 0..3)
    pub disp: i32,
    pub vsib: bool,
}

impl MemAddr {
    /// Computes the flat linear address for non-VSIB addressing modes.
    pub fn resolve(&self, regs: &[u64; 16], next_rip: u64, gs_base: u64) -> Option<u64> {
        if self.vsib || self.segment == Segment::Fs {
            return None;
        }
        let base = match self.base {
            Base::Zero => 0,
            Base::Reg(r) => regs[r as usize],
            Base::RipRel => next_rip,
        };
        let index = self
            .index
            .map_or(0, |(r, s)| regs[r as usize].wrapping_shl(u32::from(s)));
        let mut off = base
            .wrapping_add(index)
            .wrapping_add_signed(i64::from(self.disp));
        if self.addr32 {
            off = u64::from(off as u32);
        }
        if self.segment == Segment::Gs {
            off = gs_base.wrapping_add(off);
        }
        Some(off)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Reg(u8),
    Mem(MemAddr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VexInsn {
    pub map: u8,         // 1 = 0F, 2 = 0F38, 3 = 0F3A
    pub w: bool,         // VEX.W
    pub l: bool,         // false = 128-bit, true = 256-bit
    pub pp: u8,          // 0 = none, 1 = 66, 2 = F3, 3 = F2
    pub vvvv: u8,        // 0..15 (decoded, un-inverted)
    pub opcode: u8,
    pub reg: u8,         // ModRM.reg extended by VEX.R (0..15)
    pub modrm: u8,
    pub rm: Operand,
    pub imm8: Option<u8>,
    pub len: usize,
    pub raw: [u8; 15],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MovbeInsn {
    pub is_store: bool, // false = load (0F 38 F0), true = store (0F 38 F1)
    pub width: u8,      // 2, 4, or 8
    pub reg: u8,        // 0..15
    pub mem: MemAddr,
    pub len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodedInsn {
    Vex(VexInsn),
    Movbe(MovbeInsn),
}

/// Decodes a ModRM + optional SIB + displacement starting at `bytes[pos..]`.
/// Returns `(Operand, next_pos)`.
fn decode_modrm(
    bytes: &[u8],
    mut pos: usize,
    x_ext: u8,
    b_ext: u8,
    segment: Segment,
    addr32: bool,
    vsib: bool,
) -> Option<(u8, Operand, usize)> {
    let modrm = *bytes.get(pos)?;
    pos += 1;
    let mode = modrm >> 6;
    let rm = modrm & 7;
    if mode == 3 {
        if vsib {
            return None;
        }
        return Some((modrm, Operand::Reg(rm | b_ext), pos));
    }

    let mut index = None;
    let base = match rm {
        4 => {
            let sib = *bytes.get(pos)?;
            pos += 1;
            let idx = ((sib >> 3) & 7) | x_ext;
            let scale = sib >> 6;
            if vsib || idx != 4 {
                index = Some((idx, scale));
            }
            let sib_base = sib & 7;
            if mode == 0 && sib_base == 5 {
                Base::Zero
            } else {
                Base::Reg(sib_base | b_ext)
            }
        }
        5 if mode == 0 => {
            if vsib {
                return None;
            }
            Base::RipRel
        }
        _ => {
            if vsib {
                return None;
            }
            Base::Reg(rm | b_ext)
        }
    };

    let disp = match mode {
        0 if matches!(base, Base::Reg(_)) => 0,
        1 => {
            let d = *bytes.get(pos)? as i8;
            pos += 1;
            i32::from(d)
        }
        _ => {
            let b0 = *bytes.get(pos)?;
            let b1 = *bytes.get(pos + 1)?;
            let b2 = *bytes.get(pos + 2)?;
            let b3 = *bytes.get(pos + 3)?;
            pos += 4;
            i32::from_le_bytes([b0, b1, b2, b3])
        }
    };

    Some((
        modrm,
        Operand::Mem(MemAddr {
            segment,
            addr32,
            base,
            index,
            disp,
            vsib,
        }),
        pos,
    ))
}

fn vex_has_imm8(map: u8, opcode: u8) -> bool {
    match map {
        3 => true,
        1 => matches!(opcode, 0x70..=0x73 | 0xc2 | 0xc4 | 0xc5 | 0xc6),
        _ => false,
    }
}

fn vex_is_vsib(map: u8, pp: u8, opcode: u8) -> bool {
    map == 2 && pp == 1 && matches!(opcode, 0x90..=0x93)
}

/// Decodes a VEX instruction (AVX2, FMA3, BMI1, BMI2) at `bytes[0..]`.
pub fn decode_vex(bytes: &[u8]) -> Option<VexInsn> {
    let mut pos = 0usize;
    let mut segment = Segment::Flat;
    let mut addr32 = false;
    loop {
        match *bytes.get(pos)? {
            0x67 if !addr32 => addr32 = true,
            0x64 if segment == Segment::Flat => segment = Segment::Fs,
            0x65 if segment == Segment::Flat => segment = Segment::Gs,
            0x26 | 0x2e | 0x36 | 0x3e => {}
            _ => break,
        }
        pos += 1;
    }

    let (map, w, l, pp, r_ext, x_ext, b_ext, vvvv) = match *bytes.get(pos)? {
        0xc5 => {
            let b1 = *bytes.get(pos + 1)?;
            pos += 2;
            let r_ext = if (b1 & 0x80) == 0 { 8 } else { 0 };
            let vvvv = (!b1 >> 3) & 0x0f;
            let l = (b1 & 0x04) != 0;
            let pp = b1 & 0x03;
            (1u8, false, l, pp, r_ext, 0u8, 0u8, vvvv)
        }
        0xc4 => {
            let b1 = *bytes.get(pos + 1)?;
            let b2 = *bytes.get(pos + 2)?;
            pos += 3;
            let r_ext = if (b1 & 0x80) == 0 { 8 } else { 0 };
            let x_ext = if (b1 & 0x40) == 0 { 8 } else { 0 };
            let b_ext = if (b1 & 0x20) == 0 { 8 } else { 0 };
            let map = b1 & 0x1f;
            if !matches!(map, 1..=3) {
                return None;
            }
            let w = (b2 & 0x80) != 0;
            let vvvv = (!b2 >> 3) & 0x0f;
            let l = (b2 & 0x04) != 0;
            let pp = b2 & 0x03;
            (map, w, l, pp, r_ext, x_ext, b_ext, vvvv)
        }
        _ => return None,
    };

    let opcode = *bytes.get(pos)?;
    pos += 1;
    let vsib = vex_is_vsib(map, pp, opcode);
    let (modrm, rm, mut pos) = decode_modrm(bytes, pos, x_ext, b_ext, segment, addr32, vsib)?;
    let reg = ((modrm >> 3) & 7) | r_ext;

    let imm8 = if vex_has_imm8(map, opcode) {
        let imm = *bytes.get(pos)?;
        pos += 1;
        Some(imm)
    } else {
        None
    };

    if pos > 15 {
        return None;
    }
    let mut raw = [0u8; 15];
    raw[..pos].copy_from_slice(&bytes[..pos]);
    Some(VexInsn {
        map,
        w,
        l,
        pp,
        vvvv,
        opcode,
        reg,
        modrm,
        rm,
        imm8,
        len: pos,
        raw,
    })
}

/// Decodes a `MOVBE` instruction (`[66] [REX] 0F 38 F0/F1 ModRM ...`).
pub fn decode_movbe(bytes: &[u8]) -> Option<MovbeInsn> {
    let mut pos = 0usize;
    let mut operand16 = false;
    let mut addr32 = false;
    let mut segment = Segment::Flat;
    loop {
        match *bytes.get(pos)? {
            0x66 if !operand16 => operand16 = true,
            0x67 if !addr32 => addr32 = true,
            0x64 if segment == Segment::Flat => segment = Segment::Fs,
            0x65 if segment == Segment::Flat => segment = Segment::Gs,
            0x26 | 0x2e | 0x36 | 0x3e => {}
            _ => break,
        }
        pos += 1;
    }
    let rex = if (*bytes.get(pos)? & 0xf0) == 0x40 {
        let r = bytes[pos];
        pos += 1;
        r
    } else {
        0
    };
    if *bytes.get(pos)? != 0x0f || *bytes.get(pos + 1)? != 0x38 {
        return None;
    }
    let is_store = match *bytes.get(pos + 2)? {
        0xf0 => false,
        0xf1 => true,
        _ => return None,
    };
    pos += 3;
    let r_ext = if (rex & 4) != 0 { 8 } else { 0 };
    let x_ext = if (rex & 2) != 0 { 8 } else { 0 };
    let b_ext = if (rex & 1) != 0 { 8 } else { 0 };
    let (modrm, operand, pos) = decode_modrm(bytes, pos, x_ext, b_ext, segment, addr32, false)?;
    let Operand::Mem(mem) = operand else {
        return None;
    };
    if pos > 15 {
        return None;
    }
    let width = if (rex & 8) != 0 {
        8
    } else if operand16 {
        2
    } else {
        4
    };
    Some(MovbeInsn {
        is_store,
        width,
        reg: ((modrm >> 3) & 7) | r_ext,
        mem,
        len: pos,
    })
}

pub fn decode(bytes: &[u8]) -> Option<DecodedInsn> {
    if let Some(v) = decode_vex(bytes) {
        return Some(DecodedInsn::Vex(v));
    }
    if let Some(m) = decode_movbe(bytes) {
        return Some(DecodedInsn::Movbe(m));
    }
    None
}
