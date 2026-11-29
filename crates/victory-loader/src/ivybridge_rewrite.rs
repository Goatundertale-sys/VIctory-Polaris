//! Length-preserving AVX2 substitutions that have bit-identical AVX1 forms.
//!
//! Call only at a decoded instruction boundary and pass the full instruction.
//! The caller can apply a returned replacement before publishing executable code.

pub fn rewrite(instruction: &mut [u8]) -> bool {
    match instruction {
        // VBROADCASTSS xmm, xmm0..7 / VPBROADCASTD xmm, xmm0..7 (5 bytes)
        // -> VSHUFPS xmm, xmm, xmm, 0 (5 bytes, VEX2).
        [0xc4, map, 0x79, 0x18 | 0x58, operands]
            if (*map & 0x3f) == 0x22 && (*operands & 0xc0) == 0xc0 =>
        {
            let modrm = *operands;
            let source = modrm & 7;
            let vex = (*map & 0x80) | ((!source & 0x0f) << 3);
            instruction.copy_from_slice(&[0xc5, vex, 0xc6, modrm, 0]);
            return true;
        }
        // VPBROADCASTD xmm/ymm, m32 -> VBROADCASTSS xmm/ymm, m32 (AVX1).
        [0xc4, map, settings, opcode @ 0x58, modrm, ..]
            if (*map & 0x1f) == 2 && (*settings & 0xfb) == 0x79 && (*modrm & 0xc0) != 0xc0 =>
        {
            *opcode = 0x18;
            return true;
        }
        // VPBROADCASTQ xmm, xmm/m64 -> VMOVDDUP xmm, xmm/m64 (AVX1, all regs & mem).
        [0xc4, map, settings @ 0x79, opcode @ 0x59, _, ..] if (*map & 0x1f) == 2 => {
            *map = (*map & 0xe0) | 1;
            *settings = 0x7b;
            *opcode = 0x12;
            return true;
        }
        // VPBROADCASTQ ymm, m64 -> VBROADCASTSD ymm, m64 (AVX1).
        [0xc4, map, 0x7d, opcode @ 0x59, modrm, ..]
            if (*map & 0x1f) == 2 && (*modrm & 0xc0) != 0xc0 =>
        {
            *opcode = 0x19;
            return true;
        }
        // VBROADCASTI128 ymm, m128 -> VBROADCASTF128 ymm, m128 (AVX1).
        [0xc4, map, 0x7d, opcode @ 0x5a, modrm, ..]
            if (*map & 0x1f) == 2 && (*modrm & 0xc0) != 0xc0 =>
        {
            *opcode = 0x1a;
            return true;
        }
        // VPMASKMOVD / VPMASKMOVQ (load 0x8c, store 0x8e, 128 & 256-bit)
        // -> VMASKMOVPS (0x2c/0x2e, W=0) / VMASKMOVPD (0x2d/0x2f, W=0).
        [0xc4, map, settings, opcode @ (0x8c | 0x8e), modrm, ..]
            if (*map & 0x1f) == 2 && (*settings & 0x03) == 0x01 && (*modrm & 0xc0) != 0xc0 =>
        {
            let is_store = *opcode == 0x8e;
            if *settings & 0x80 != 0 {
                // W=1: 64-bit lanes -> VMASKMOVPD (W=0)
                *settings &= !0x80;
                *opcode = if is_store { 0x2f } else { 0x2d };
            } else {
                // W=0: 32-bit lanes -> VMASKMOVPS (W=0)
                *opcode = if is_store { 0x2e } else { 0x2c };
            }
            return true;
        }
        // VINSERTI128 (0x38) / VEXTRACTI128 (0x39) -> VINSERTF128 / VEXTRACTF128.
        [0xc4, map, settings, opcode @ (0x38 | 0x39), _, .., _]
            if (*map & 0x1f) == 3 && (*settings & 0x87) == 0x05 =>
        {
            *opcode -= 0x20;
            return true;
        }
        // VPERM2I128 (0x46) -> VPERM2F128 (0x06).
        [0xc4, map, settings, opcode @ 0x46, _, .., _]
            if (*map & 0x1f) == 3 && (*settings & 0x87) == 0x05 =>
        {
            *opcode = 0x06;
            return true;
        }
        // VPBLENDD (0x02, 128 & 256-bit) -> VBLENDPS (0x0c, same L).
        [0xc4, map, settings, opcode @ 0x02, _, .., _]
            if (*map & 0x1f) == 3 && (*settings & 0x83) == 0x01 =>
        {
            *opcode = 0x0c;
            return true;
        }
        _ => {}
    }

    let (opcode, settings) = match instruction {
        [0xc5, settings, opcode, _, ..] => (opcode, settings),
        [0xc4, map, settings, opcode, _, ..] if (*map & 0x1f) == 1 => (opcode, settings),
        _ => return false,
    };
    if (*settings & 0x07) != 0x05 {
        return false;
    }
    match *opcode {
        0xdb => {
            // VPAND -> VANDPS
            *settings &= !0x03;
            *opcode = 0x54;
            true
        }
        0xdf => {
            // VPANDN -> VANDNPS
            *settings &= !0x03;
            *opcode = 0x55;
            true
        }
        0xeb => {
            // VPOR -> VORPS
            *settings &= !0x03;
            *opcode = 0x56;
            true
        }
        0xef => {
            // VPXOR -> VXORPS
            *settings &= !0x03;
            *opcode = 0x57;
            true
        }
        0x62 => {
            // VPUNPCKLDQ -> VUNPCKLPS
            *settings &= !0x03;
            *opcode = 0x14;
            true
        }
        0x6a => {
            // VPUNPCKHDQ -> VUNPCKHPS
            *settings &= !0x03;
            *opcode = 0x15;
            true
        }
        0x6c => {
            // VPUNPCKLQDQ -> VUNPCKLPD (keeps pp=66)
            *opcode = 0x14;
            true
        }
        0x6d => {
            // VPUNPCKHQDQ -> VUNPCKHPD (keeps pp=66)
            *opcode = 0x15;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn preserves_width_registers_and_immediates() {
        for (mut original, expected) in [
            // vpxor ymm0, ymm0, ymm0 -> vxorps ymm0, ymm0, ymm0
            (vec![0xc5, 0xfd, 0xef, 0xc0], vec![0xc5, 0xfc, 0x57, 0xc0]),
            // vpor ymm9, ymm8, ymm10 -> vorps ymm9, ymm8, ymm10
            (vec![0xc4, 0x41, 0x3d, 0xeb, 0xca], vec![0xc4, 0x41, 0x3c, 0x56, 0xca]),
            // vextracti128 -> vextractf128
            (vec![0xc4, 0xe3, 0x7d, 0x39, 0xc0, 1], vec![0xc4, 0xe3, 0x7d, 0x19, 0xc0, 1]),
            // vinserti128 -> vinsertf128
            (vec![0xc4, 0xe3, 0x7d, 0x38, 0xc2, 1], vec![0xc4, 0xe3, 0x7d, 0x18, 0xc2, 1]),
            // vperm2i128 -> vperm2f128
            (vec![0xc4, 0xe3, 0x75, 0x46, 0xc2, 0x21], vec![0xc4, 0xe3, 0x75, 0x06, 0xc2, 0x21]),
            // vpblendd -> vblendps (256-bit and 128-bit)
            (vec![0xc4, 0xe3, 0x75, 0x02, 0xc2, 0xa5], vec![0xc4, 0xe3, 0x75, 0x0c, 0xc2, 0xa5]),
            (vec![0xc4, 0xe3, 0x71, 0x02, 0xc2, 0x05], vec![0xc4, 0xe3, 0x71, 0x0c, 0xc2, 0x05]),
            // vbroadcastss xmm10, xmm1 -> vshufps xmm10, xmm1, xmm1, 0
            (vec![0xc4, 0x62, 0x79, 0x18, 0xd1], vec![0xc5, 0x70, 0xc6, 0xd1, 0]),
            // vpbroadcastd xmm10, xmm1 -> vshufps xmm10, xmm1, xmm1, 0
            (vec![0xc4, 0x62, 0x79, 0x58, 0xd1], vec![0xc5, 0x70, 0xc6, 0xd1, 0]),
            // vpbroadcastd ymm0, [rax] -> vbroadcastss ymm0, [rax]
            (vec![0xc4, 0xe2, 0x7d, 0x58, 0x00], vec![0xc4, 0xe2, 0x7d, 0x18, 0x00]),
            // vpbroadcastq xmm10, xmm11 -> vmovddup xmm10, xmm11
            (vec![0xc4, 0x42, 0x79, 0x59, 0xd3], vec![0xc4, 0x41, 0x7b, 0x12, 0xd3]),
            // vpbroadcastq ymm0, [rax] -> vbroadcastsd ymm0, [rax]
            (vec![0xc4, 0xe2, 0x7d, 0x59, 0x00], vec![0xc4, 0xe2, 0x7d, 0x19, 0x00]),
            // vpmaskmovd ymm0, ymm1, [rax] -> vmaskmovps ymm0, ymm1, [rax]
            (vec![0xc4, 0xe2, 0x75, 0x8c, 0x00], vec![0xc4, 0xe2, 0x75, 0x2c, 0x00]),
            // vpmaskmovq [rax], ymm1, ymm0 -> vmaskmovpd [rax], ymm1, ymm0
            (vec![0xc4, 0xe2, 0xf5, 0x8e, 0x00], vec![0xc4, 0xe2, 0x75, 0x2f, 0x00]),
            // vpunpckldq / vpunpckhqdq
            (vec![0xc5, 0xf5, 0x62, 0xc2], vec![0xc5, 0xf4, 0x14, 0xc2]),
            (vec![0xc5, 0xf5, 0x6d, 0xc2], vec![0xc5, 0xf5, 0x15, 0xc2]),
        ] {
            assert!(rewrite(&mut original), "failed to rewrite {original:02x?}");
            assert_eq!(original, expected);
        }
        let mut avx_128 = [0xc5, 0xf9, 0xef, 0xc0];
        assert!(!rewrite(&mut avx_128));
        let mut avx2_256 = [0xc4, 0xe2, 0x7d, 0x18, 0xc0];
        assert!(!rewrite(&mut avx2_256));
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn replacements_execute_on_avx_with_exact_bits() {
        assert!(std::is_x86_feature_detected!("avx"));
        let a = [0x7fc0_0001_u32, 1, 2, 3, 0x7f80_0001, 5, 6, 7];
        let b = [0x8000_0000_u32, 8, 7, 6, 0x80ff_ffff, 4, 3, 2];
        let mask = [0x8000_0000_u32, 0, 0x8000_0000, 0, 0, 0x8000_0000, 0, 0x8000_0000];
        let mut result = [0_u32; 8];
        let mut broadcast = [0_u32; 8];
        let mut blended = [0_u32; 8];
        let mut masked_load = [0_u32; 8];
        let mut bcast_q = [0_u32; 8];
        let mut unpck = [0_u32; 8];
        unsafe {
            std::arch::asm!(
                "vmovdqu ymm0, [{a}]",
                "vmovdqu ymm1, [{b}]",
                // vxorps ymm0, ymm0, ymm1
                ".byte 0xc5, 0xfc, 0x57, 0xc1",
                // vextractf128 xmm2, ymm0, 1
                ".byte 0xc4, 0xe3, 0x7d, 0x19, 0xc2, 1",
                // vinsertf128 ymm0, ymm0, xmm2, 0
                ".byte 0xc4, 0xe3, 0x7d, 0x18, 0xc2, 0",
                "vmovdqu [{result}], ymm0",
                // vshufps xmm10, xmm1, xmm1, 0 (from vpbroadcastd xmm10, xmm1)
                "vmovdqu ymm10, [{a}]",
                "vmovdqu xmm1, [{a} + 16]",
                ".byte 0xc5, 0x70, 0xc6, 0xd1, 0",
                "vmovdqu [{broadcast}], ymm10",
                // vblendps ymm0, ymm1, ymm2, 0xa5 (from vpblendd)
                "vmovdqu ymm1, [{a}]",
                "vmovdqu ymm2, [{b}]",
                ".byte 0xc4, 0xe3, 0x75, 0x0c, 0xc2, 0xa5",
                "vmovdqu [{blended}], ymm0",
                // vmaskmovps ymm0, ymm3, [{a}] (from vpmaskmovd)
                "vmovdqu ymm3, [{mask}]",
                ".byte 0xc4, 0xe2, 0x65, 0x2c, 0x00",
                "vmovdqu [{masked_load}], ymm0",
                // vmovddup xmm10, xmm11 (from vpbroadcastq xmm10, xmm11)
                "vmovdqu ymm11, [{a}]",
                ".byte 0xc4, 0x41, 0x7b, 0x12, 0xd3",
                "vmovdqu [{bcast_q}], ymm10",
                // vunpcklps ymm0, ymm1, ymm2 (from vpunpckldq)
                ".byte 0xc5, 0xf4, 0x14, 0xc2",
                "vmovdqu [{unpck}], ymm0",
                "vzeroupper",
                a = in(reg) a.as_ptr(),
                b = in(reg) b.as_ptr(),
                mask = in(reg) mask.as_ptr(),
                result = in(reg) result.as_mut_ptr(),
                broadcast = in(reg) broadcast.as_mut_ptr(),
                blended = in(reg) blended.as_mut_ptr(),
                masked_load = in(reg) masked_load.as_mut_ptr(),
                bcast_q = in(reg) bcast_q.as_mut_ptr(),
                unpck = in(reg) unpck.as_mut_ptr(),
                in("rax") a.as_ptr(),
                out("ymm0") _,
                out("ymm1") _,
                out("ymm2") _,
                out("ymm3") _,
                out("ymm10") _,
                out("ymm11") _,
                options(nostack, preserves_flags)
            );
        }
        let upper: [u32; 4] = std::array::from_fn(|i| a[4 + i] ^ b[4 + i]);
        assert_eq!(result[..4], upper);
        assert_eq!(result[4..], upper);
        assert_eq!(broadcast[..4], [a[4]; 4]);
        assert_eq!(broadcast[4..], [0; 4]);
        for i in 0..8 {
            let expected = if (0xa5 >> i) & 1 != 0 { b[i] } else { a[i] };
            assert_eq!(blended[i], expected, "vpblendd lane {i}");
            let expected_m = if (mask[i] >> 31) != 0 { a[i] } else { 0 };
            assert_eq!(masked_load[i], expected_m, "vpmaskmovd lane {i}");
        }
        assert_eq!(bcast_q[0..4], [a[0], a[1], a[0], a[1]]);
        assert_eq!(bcast_q[4..8], [0; 4]);
        assert_eq!(unpck, [a[0], b[0], a[1], b[1], a[4], b[4], a[5], b[5]]);
    }
}
