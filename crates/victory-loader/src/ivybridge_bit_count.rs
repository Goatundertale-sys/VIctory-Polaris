//! Decode and emulate the defined results of x86-64 TZCNT/LZCNT.
//!
//! These encodings execute as BSF/BSR on Ivy Bridge. A compatibility layer
//! must redirect known sites before the host executes them. The decoder
//! only accepts ordinary compiler encodings with one prefix per group and
//! an optional final REX. Address translation and memory faults belong to
//! the caller.

const CARRY: u32 = 1 << 0;
const ZERO: u32 = 1 << 6;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Segment {
    #[default]
    Flat,
    Fs,
    Gs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryRead {
    /// Effective offset before adding the segment base.
    pub offset: u64,
    pub segment: Segment,
    pub size: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Width {
    Word,
    Dword,
    Qword,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Base {
    Zero,
    Register(usize),
    NextIp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Address {
    pub base: Base,
    pub index: Option<(usize, u8)>,
    pub displacement: i32,
    pub addr32: bool,
    pub segment: Segment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Register(usize),
    Memory(Address),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BitCount {
    pub leading: bool,
    pub width: Width,
    pub destination: usize,
    pub source: Source,
    pub len: usize,
}

impl BitCount {
    pub fn len(self) -> usize {
        self.len
    }

    /// GPRs are in ModRM order (RAX, RCX, RDX, RBX, RSP, RBP, RSI, RDI, R8..R15).
    /// The memory callback must return `size` bytes as a little-endian integer.
    /// A failed read leaves registers and EFLAGS intact. Undefined status bits
    /// retain their prior values. Success returns the next instruction pointer.
    pub fn emulate(
        self,
        regs: &mut [u64; 16],
        eflags: &mut u32,
        rip: u64,
        read_memory: impl FnOnce(MemoryRead) -> Option<u64>,
    ) -> Option<u64> {
        let next_ip = rip.wrapping_add(self.len as u64);
        let size = match self.width {
            Width::Word => 2,
            Width::Dword => 4,
            Width::Qword => 8,
        };
        let source = match self.source {
            Source::Register(reg) => regs[reg],
            Source::Memory(address) => {
                let base = match address.base {
                    Base::Zero => 0,
                    Base::Register(reg) => regs[reg],
                    Base::NextIp => next_ip,
                };
                let index = address.index.map_or(0, |(reg, shift)| regs[reg] << shift);
                let offset = base
                    .wrapping_add(index)
                    .wrapping_add_signed(address.displacement.into());
                let offset = if address.addr32 {
                    u64::from(offset as u32)
                } else {
                    offset
                };
                read_memory(MemoryRead {
                    offset,
                    segment: address.segment,
                    size,
                })?
            }
        };

        let count = match (self.leading, self.width) {
            (true, Width::Word) => (source as u16).leading_zeros(),
            (true, Width::Dword) => (source as u32).leading_zeros(),
            (true, Width::Qword) => source.leading_zeros(),
            (false, Width::Word) => (source as u16).trailing_zeros(),
            (false, Width::Dword) => (source as u32).trailing_zeros(),
            (false, Width::Qword) => source.trailing_zeros(),
        };
        let result = u64::from(count);
        let destination = &mut regs[self.destination];
        *destination = match self.width {
            Width::Word => (*destination & !u64::from(u16::MAX)) | result,
            Width::Dword | Width::Qword => result,
        };
        *eflags &= !(CARRY | ZERO);
        if count == size as u32 * 8 {
            *eflags |= CARRY;
        }
        if count == 0 {
            *eflags |= ZERO;
        }
        Some(next_ip)
    }
}

/// Decodes one instruction at a known boundary. If a manifest provides the
/// original bytes, also require `len() == bytes.len()` before applying it.
pub fn decode(bytes: &[u8]) -> Option<BitCount> {
    let mut next = bytes.iter().copied();
    let mut f3 = false;
    let mut operand16 = false;
    let mut addr32 = false;
    let mut segment = None;
    let mut opcode = next.next()?;
    loop {
        match opcode {
            0xf3 if !f3 => f3 = true,
            0x66 if !operand16 => operand16 = true,
            0x67 if !addr32 => addr32 = true,
            0x64 if segment.is_none() => segment = Some(Segment::Fs),
            0x65 if segment.is_none() => segment = Some(Segment::Gs),
            0x26 | 0x2e | 0x36 | 0x3e if segment.is_none() => segment = Some(Segment::Flat),
            _ => break,
        }
        opcode = next.next()?;
    }
    let rex = if (0x40..=0x4f).contains(&opcode) {
        let rex = opcode;
        opcode = next.next()?;
        rex
    } else {
        0
    };
    if !f3 || opcode != 0x0f {
        return None;
    }
    let leading = match next.next()? {
        0xbc => false,
        0xbd => true,
        _ => return None,
    };
    let width = if rex & 8 != 0 {
        Width::Qword
    } else if operand16 {
        Width::Word
    } else {
        Width::Dword
    };
    let modrm = next.next()?;
    let mode = modrm >> 6;
    let rm = modrm & 7;
    let extend = |reg: u8, bit: u8| usize::from(reg) + if rex & bit != 0 { 8 } else { 0 };
    let destination = extend((modrm >> 3) & 7, 4);
    let source = if mode == 3 {
        Source::Register(extend(rm, 1))
    } else {
        let mut index = None;
        let base = match rm {
            4 => {
                let sib = next.next()?;
                let sib_index = extend((sib >> 3) & 7, 2);
                if sib_index != 4 {
                    index = Some((sib_index, sib >> 6));
                }
                let sib_base = sib & 7;
                if mode == 0 && sib_base == 5 {
                    Base::Zero
                } else {
                    Base::Register(extend(sib_base, 1))
                }
            }
            5 if mode == 0 => Base::NextIp,
            _ => Base::Register(extend(rm, 1)),
        };
        let displacement = match mode {
            0 if matches!(base, Base::Register(_)) => 0,
            1 => i32::from(next.next()? as i8),
            _ => i32::from_le_bytes([next.next()?, next.next()?, next.next()?, next.next()?]),
        };
        Source::Memory(Address {
            base,
            index,
            displacement,
            addr32,
            segment: segment.unwrap_or_default(),
        })
    };
    let len = bytes.len() - next.len();
    (len <= 15).then_some(BitCount {
        leading,
        width,
        destination,
        source,
        len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_zero_and_first_bit_differ_from_legacy_aliases() {
        let mut regs = [0; 16];
        let mut flags = 0x282;
        for (opcode, edge) in [(0xbc, 1), (0xbd, 1 << 31)] {
            let operation = decode(&[0xf3, 0x0f, opcode, 0xc1]).unwrap();
            regs[0] = u64::MAX;
            regs[1] = 1 << 32; // A zero source when read as ECX.
            assert_eq!(operation.emulate(&mut regs, &mut flags, 10, |_| panic!()), Some(14));
            assert_eq!(regs[0], 32);
            assert_eq!(flags, 0x282 | CARRY);

            regs[1] = edge;
            operation.emulate(&mut regs, &mut flags, 10, |_| panic!()).unwrap();
            assert_eq!(regs[0], 0);
            assert_eq!(flags, 0x282 | ZERO);
        }
    }

    #[test]
    fn writes_only_the_selected_register_width() {
        let mut regs = [0; 16];
        let mut flags = CARRY | ZERO;
        let word = decode(&[0x66, 0xf3, 0x41, 0x0f, 0xbc, 0xc0]).unwrap();
        regs[0] = 0xaaaabbbbccccffff;
        regs[8] = 1 << 20;
        word.emulate(&mut regs, &mut flags, 0, |_| panic!()).unwrap();
        assert_eq!(regs[0], 0xaaaabbbbcccc0010);
        assert_eq!(flags, CARRY);

        let qword = decode(&[0x66, 0xf3, 0x4d, 0x0f, 0xbd, 0xc0]).unwrap();
        regs[8] = 1 << 40;
        qword.emulate(&mut regs, &mut flags, 0, |_| panic!()).unwrap();
        assert_eq!(regs[8], 23); // REX.W wins over 66, with source and destination aliased.
        assert_eq!(flags, 0);
    }

    #[test]
    fn decodes_signed_sib_displacement_and_extended_registers() {
        let operation = decode(&[0x65, 0xf3, 0x4f, 0x0f, 0xbd, 0x54, 0xac, 0x80]).unwrap();
        let mut regs = [0; 16];
        let mut flags = 0;
        regs[12] = 0x190;
        regs[13] = 3;
        assert_eq!(
            operation.emulate(&mut regs, &mut flags, 0x1000, |read| {
                assert_eq!(
                    read,
                    MemoryRead {
                        offset: 0x11c,
                        segment: Segment::Gs,
                        size: 8
                    }
                );
                Some(16)
            }),
            Some(0x1008)
        );
        assert_eq!(regs[10], 59);
    }

    #[test]
    fn addresses_use_next_ip_or_sib_no_base_and_apply_addr32_wrap() {
        let mut regs = [0; 16];
        let mut flags = 0;
        let ip_relative = decode(&[0x67, 0xf3, 0x0f, 0xbc, 5, 0xf8, 0xff, 0xff, 0xff]).unwrap();
        ip_relative
            .emulate(&mut regs, &mut flags, 0x1_ffff_ffff, |read| {
                assert_eq!(
                    read,
                    MemoryRead {
                        offset: 0,
                        segment: Segment::Flat,
                        size: 4
                    }
                );
                Some(2)
            })
            .unwrap();
        assert_eq!(regs[0], 1);

        let no_base = decode(&[0x64, 0xf3, 0x4b, 0x0f, 0xbc, 4, 0x65, 0xf0, 0xff, 0xff, 0xff]).unwrap();
        regs[12] = 13;
        regs[13] = 0x1000;
        no_base
            .emulate(&mut regs, &mut flags, 0, |read| {
                assert_eq!(
                    read,
                    MemoryRead {
                        offset: 10,
                        segment: Segment::Fs,
                        size: 8
                    }
                );
                Some(0)
            })
            .unwrap();
        assert_eq!(regs[0], 64);
        assert_eq!(flags, CARRY);
    }

    #[test]
    fn failed_reads_and_non_count_instructions_do_not_run() {
        let operation = decode(&[0xf3, 0x0f, 0xbc, 0]).unwrap();
        let mut regs = [20; 16];
        let mut flags = 0x246;
        assert_eq!(operation.emulate(&mut regs, &mut flags, 0x1000, |_| None), None);
        assert_eq!(regs, [20; 16]);
        assert_eq!(flags, 0x246);
        assert_eq!(operation.len(), 4);
        assert!(decode(&[0xf3, 0x0f, 0xbc, 4]).is_none()); // Missing SIB.
        assert!(decode(&[0x0f, 0xbd, 0xc0]).is_none()); // Genuine BSR.
        assert!(decode(&[0xf0, 0xf3, 0x0f, 0xbc, 0xc0]).is_none()); // LOCK is invalid.
    }
}
