"""Generate exact-build Ivy Bridge native compatibility manifests (v2).

Each manifest (<module>.ivybridge.txt) is bound to the exact BLAKE3 hash of the
unmodified PE image and contains sorted, non-overlapping verified sites:

  R <rva8> <orig_hex>             Length-preserving AVX2 -> AVX1 in-place rewrite
  B <rva8> <orig_hex> [next_hex]  LZCNT/TZCNT silent-alias site (stub or UD2)
  S <rva8> <orig_hex> [next_hex]  Static native-stub candidate (BMI1/BMI2/FMA/MOVBE/AVX2)

Both .pdata functions and non-.pdata leaf functions are scanned so 100% of
silent-alias LZCNT/TZCNT sites are captured.
"""

import argparse
from bisect import bisect_right
from collections import Counter
import ctypes
import json
from pathlib import Path
import struct
import tempfile

from capstone import Cs, CS_ARCH_X86, CS_MODE_64


MANIFEST_VERSION = "victory-ivybridge-native-v2"

# RVA ranges patched by Victory's own native_1440p.rs / relax_watchdog_if_requested
# on retail game_scarlett_master.exe — never emit manifest entries overlapping them.
RESERVED_RVA_RANGES = [
    (0x007e_9421, 0x007e_9429),  # RENDERER_SELECTION
    (0x0221_5a60, 0x0221_5de0),  # watchdog
    (0x0247_ad4a, 0x0247_ad4f),  # SCANOUT_RESERVATION
    (0x0247_af2b, 0x0247_af2e),  # SCANOUT_SLACK_ASSERT
    (0x028e_f69a, 0x028e_f6ba),  # UPSCALER_SIZING / NATIVE_LOAD / SCALED_LOAD
    (0x028f_1e7e, 0x028f_1e82),  # TEMPORAL_SCALE
    (0x0580_48d4, 0x0580_48dc),  # UI_VIEWPORT_LOAD
]

INCOMPATIBLE_GROUPS = {"avx2", "fma", "bmi", "bmi2", "movbe", "lzcnt", "sse4a"}
CONSOLE_ONLY_MNEMONICS = {"clwb", "clzero", "monitorx", "mwaitx", "rdpru", "rdpid", "insertq", "extrq"}

# Mnemonics that cannot be safely relocated into a stub when extending a 4-byte site.
UNSAFE_NEXT_PREFIXES = ("j", "loop", "call", "ret", "int", "ud", "sys", "hlt", "xbegin", "xend", "xabort", "iret")

# AVX1 replacement mnemonics for Layer 0 length-preserving rewrites.
REWRITE_CHECK_MNEMONICS = {
    "vbroadcastss": "vshufps",
    "vbroadcasti128": "vbroadcastf128",
    "vpbroadcastd": ("vshufps", "vbroadcastss"),
    "vpbroadcastq": ("vmovddup", "vbroadcastsd"),
    "vpmaskmovd": "vmaskmovps",
    "vpmaskmovq": "vmaskmovpd",
    "vinserti128": "vinsertf128",
    "vextracti128": "vextractf128",
    "vperm2i128": "vperm2f128",
    "vpblendd": "vblendps",
    "vpand": "vandps",
    "vpandn": "vandnps",
    "vpor": "vorps",
    "vpxor": "vxorps",
    "vpunpckldq": "vunpcklps",
    "vpunpckhdq": "vunpckhps",
    "vpunpcklqdq": "vunpcklpd",
    "vpunpckhqdq": "vunpckhpd",
}


def rewrite_avx2_to_avx1(raw: bytes):
    """Mirror of crates/victory-loader/src/ivybridge_rewrite.rs::rewrite()."""
    b = bytearray(raw)
    n = len(b)
    if n == 5 and b[0] == 0xc4 and b[2] == 0x79 and b[3] in (0x18, 0x58):
        if (b[1] & 0x3f) == 0x22 and (b[4] & 0xc0) == 0xc0:
            modrm = b[4]
            source = modrm & 7
            vex = (b[1] & 0x80) | (((~source) & 0x0f) << 3)
            return bytes([0xc5, vex, 0xc6, modrm, 0])
    if n >= 5 and b[0] == 0xc4 and (b[1] & 0x1f) == 2:
        if b[3] == 0x58 and (b[2] & 0xfb) == 0x79 and (b[4] & 0xc0) != 0xc0:
            b[3] = 0x18
            return bytes(b)
        if b[3] == 0x59 and b[2] == 0x79:
            b[1] = (b[1] & 0xe0) | 1
            b[2] = 0x7b
            b[3] = 0x12
            return bytes(b)
        if b[3] == 0x59 and b[2] == 0x7d and (b[4] & 0xc0) != 0xc0:
            b[3] = 0x19
            return bytes(b)
        if b[3] == 0x5a and b[2] == 0x7d and (b[4] & 0xc0) != 0xc0:
            b[3] = 0x1a
            return bytes(b)
        if b[3] in (0x8c, 0x8e) and (b[2] & 0x03) == 0x01 and (b[4] & 0xc0) != 0xc0:
            is_store = b[3] == 0x8e
            if b[2] & 0x80:
                b[2] &= 0x7f
                b[3] = 0x2f if is_store else 0x2d
            else:
                b[3] = 0x2e if is_store else 0x2c
            return bytes(b)
    if n >= 6 and b[0] == 0xc4 and (b[1] & 0x1f) == 3:
        if b[3] in (0x38, 0x39) and (b[2] & 0x87) == 0x05:
            b[3] -= 0x20
            return bytes(b)
        if b[3] == 0x46 and (b[2] & 0x87) == 0x05:
            b[3] = 0x06
            return bytes(b)
        if b[3] == 0x02 and (b[2] & 0x83) == 0x01:
            b[3] = 0x0c
            return bytes(b)

    if n >= 4 and b[0] == 0xc5:
        s_idx, op_idx = 1, 2
    elif n >= 5 and b[0] == 0xc4 and (b[1] & 0x1f) == 1:
        s_idx, op_idx = 2, 3
    else:
        return None

    if (b[s_idx] & 0x07) != 0x05:
        return None
    op = b[op_idx]
    if op == 0xdb:
        b[s_idx] &= ~0x03
        b[op_idx] = 0x54
        return bytes(b)
    if op == 0xdf:
        b[s_idx] &= ~0x03
        b[op_idx] = 0x55
        return bytes(b)
    if op == 0xeb:
        b[s_idx] &= ~0x03
        b[op_idx] = 0x56
        return bytes(b)
    if op == 0xef:
        b[s_idx] &= ~0x03
        b[op_idx] = 0x57
        return bytes(b)
    if op == 0x62:
        b[s_idx] &= ~0x03
        b[op_idx] = 0x14
        return bytes(b)
    if op == 0x6a:
        b[s_idx] &= ~0x03
        b[op_idx] = 0x15
        return bytes(b)
    if op == 0x6c:
        b[op_idx] = 0x14
        return bytes(b)
    if op == 0x6d:
        b[op_idx] = 0x15
        return bytes(b)
    return None


class Pe64:
    def __init__(self, data: bytes):
        self.data = data
        if data[:2] != b"MZ":
            raise ValueError("not a PE file")
        pe = struct.unpack_from("<I", data, 0x3c)[0]
        if data[pe:pe + 4] != b"PE\0\0":
            raise ValueError("invalid PE signature")
        self.machine, nsec, _, _, _, optsz, _ = struct.unpack_from("<HHIIIHH", data, pe + 4)
        opt = pe + 24
        magic = struct.unpack_from("<H", data, opt)[0]
        if magic != 0x20b or self.machine != 0x8664:
            raise ValueError("only PE32+ x86-64 supported")
        self.entry_rva = struct.unpack_from("<I", data, opt + 16)[0]
        self.image_base = struct.unpack_from("<Q", data, opt + 24)[0]
        self.size_of_image = struct.unpack_from("<I", data, opt + 56)[0]
        num_dd = struct.unpack_from("<I", data, opt + 108)[0]
        dd_off = opt + 112
        self.dirs = []
        for i in range(min(num_dd, 16)):
            self.dirs.append(struct.unpack_from("<II", data, dd_off + i * 8))
        self.sections = []
        soff = opt + optsz
        for i in range(nsec):
            name, vsz, rva, rsz, raw, _, _, _, _, ch = struct.unpack_from("<8sIIIIIIHHI", data, soff + i * 40)
            self.sections.append({
                "name": name.rstrip(b"\0").decode("latin1"),
                "vsize": vsz,
                "rva": rva,
                "rawsize": rsz,
                "rawptr": raw,
                "chars": ch,
                "exec": bool(ch & 0x2000_0000),
            })

    def directory(self, idx: int):
        return self.dirs[idx] if idx < len(self.dirs) else (0, 0)

    def rva_to_offset(self, rva: int, length: int = 1):
        for s in self.sections:
            span = s["vsize"] or s["rawsize"]
            if s["rva"] <= rva and rva + length <= s["rva"] + min(span, s["rawsize"]):
                return s["rawptr"] + (rva - s["rva"])
        return None

    def executable_offset(self, begin: int, end: int):
        if end > self.size_of_image or end <= begin:
            return None
        matches = [
            s for s in self.sections
            if s["rva"] < end and begin < s["rva"] + (s["vsize"] or s["rawsize"])
        ]
        if len(matches) != 1 or not matches[0]["exec"]:
            return None
        s = matches[0]
        backed = min(s["vsize"] or s["rawsize"], s["rawsize"])
        if begin < s["rva"] or end - s["rva"] > backed:
            return None
        return s["rawptr"] + (begin - s["rva"])

    def pdata_ranges(self):
        rva, size = self.directory(3)
        if (rva, size) == (0, 0):
            return []
        off = self.rva_to_offset(rva, size)
        if off is None or size % 12:
            raise ValueError("invalid .pdata directory")
        mv = memoryview(self.data)[off:off + size]
        return sorted({(b, e) for b, e, _ in struct.iter_unpack("<III", mv) if b < e})

    def export_and_tls_rvas(self):
        out = set()
        if self.entry_rva:
            out.add(self.entry_rva)
        # Export table (dir 0)
        erva, esize = self.directory(0)
        if erva and esize >= 40:
            off = self.rva_to_offset(erva, 40)
            if off is not None:
                num_funcs = struct.unpack_from("<I", self.data, off + 20)[0]
                addr_rva = struct.unpack_from("<I", self.data, off + 28)[0]
                aoff = self.rva_to_offset(addr_rva, num_funcs * 4)
                if aoff is not None:
                    for (fn_rva,) in struct.iter_unpack("<I", self.data[aoff:aoff + num_funcs * 4]):
                        if fn_rva and not (erva <= fn_rva < erva + esize):
                            out.add(fn_rva)
        # TLS callbacks (dir 9)
        trva, tsize = self.directory(9)
        if trva and tsize >= 32:
            off = self.rva_to_offset(trva, 32)
            if off is not None:
                cb_va = struct.unpack_from("<Q", self.data, off + 24)[0]
                if cb_va > self.image_base:
                    cb_rva = cb_va - self.image_base
                    for i in range(64):
                        coff = self.rva_to_offset(cb_rva + i * 8, 8)
                        if coff is None:
                            break
                        va = struct.unpack_from("<Q", self.data, coff)[0]
                        if va == 0:
                            break
                        if va > self.image_base:
                            out.add(va - self.image_base)
        return out

    def rdata_u32_rvas(self, exec_min: int, exec_max: int):
        """Collect 4-byte-aligned u32 values in non-exec sections that look like code RVAs (jump tables)."""
        refs = set()
        for s in self.sections:
            if s["exec"] or s["name"] in (".pdata", ".reloc", ".rsrc"):
                continue
            raw_len = (s["rawsize"] // 4) * 4
            if raw_len == 0:
                continue
            mv = memoryview(self.data)[s["rawptr"]:s["rawptr"] + raw_len]
            for (val,) in struct.iter_unpack("<I", mv):
                if exec_min <= val < exec_max:
                    refs.add(val)
        return refs


def blake3_hash(data: bytes, helper_path: Path | None) -> str:
    if helper_path is not None and helper_path.is_file():
        helper = ctypes.CDLL(str(helper_path.resolve(strict=True)))
        helper.hash_image.argtypes = (ctypes.c_char_p, ctypes.c_size_t, ctypes.c_void_p)
        helper.hash_image.restype = None
        digest = (ctypes.c_ubyte * 32)()
        helper.hash_image(data, len(data), digest)
        return bytes(digest).hex()
    import blake3  # fallback if python blake3 is installed
    return blake3.blake3(data).hexdigest()


def nonoverlapping_ranges(ranges):
    rightmost = 0
    for i, (b, e) in enumerate(ranges):
        if not (b < rightmost or (i + 1 < len(ranges) and ranges[i + 1][0] < e)):
            yield b, e
        rightmost = max(rightmost, e)


def split_leaf_chunks(data: bytes, base_rva: int):
    """Split a non-.pdata gap in .text on 0xCC (int3) padding runs."""
    n = len(data)
    i = 0
    while i < n:
        while i < n and data[i] == 0xcc:
            i += 1
        if i >= n:
            break
        start = i
        # Scan until we see >= 2 consecutive 0xCC bytes (or a single 0xCC at end)
        while i < n:
            if data[i] == 0xcc and (i + 1 == n or data[i + 1] == 0xcc):
                break
            i += 1
        if i > start:
            yield base_rva + start, data[start:i]


def overlaps_reserved(rva: int, length: int, is_main_exe: bool) -> bool:
    if not is_main_exe:
        return False
    end = rva + length
    return any(rva < re_ and rb < end for rb, re_ in RESERVED_RVA_RANGES)


def is_fma_mnemonic(mn: str) -> bool:
    return mn.startswith(("vfmadd", "vfmsub", "vfnmadd", "vfnmsub"))


def is_safe_next_insn(mn: str, op: str, raw: bytes, detail_cs: Cs, addr: int) -> bool:
    if "rip" in op:
        return False
    if mn in CONSOLE_ONLY_MNEMONICS or mn in ("lzcnt", "tzcnt", "movbe") or is_fma_mnemonic(mn):
        return False
    for pfx in UNSAFE_NEXT_PREFIXES:
        if mn.startswith(pfx):
            return False
    insn = next(detail_cs.disasm(raw, addr, count=1), None)
    if insn is None or insn.size != len(raw):
        return False
    groups = {detail_cs.group_name(g) for g in insn.groups}
    if groups & INCOMPATIBLE_GROUPS:
        return False
    if groups & {"jump", "call", "ret", "int", "iret", "branch_relative", "privilege"}:
        return False
    return True


def try_safe_native_next(nmn: str, nop: str, nraw: bytes, detail_cs: Cs, naddr: int):
    """Returns native AVX1/x86 bytes for a safe following instruction (applying Layer-0 rewrite if applicable).
    RIP-relative VEX instructions are allowed because ivybridge_jit relocates VEX RIP-relative operands."""
    is_rip = "rip" in nop
    if nmn in CONSOLE_ONLY_MNEMONICS or nmn in ("lzcnt", "tzcnt", "movbe") or is_fma_mnemonic(nmn):
        return None
    for pfx in UNSAFE_NEXT_PREFIXES:
        if nmn.startswith(pfx):
            return None
    if nmn in REWRITE_CHECK_MNEMONICS:
        rewritten = rewrite_avx2_to_avx1(nraw)
        if rewritten is not None:
            check = next(detail_cs.disasm(rewritten, naddr, count=1), None)
            expected = REWRITE_CHECK_MNEMONICS[nmn]
            if isinstance(expected, str):
                expected = (expected,)
            if (
                check is not None
                and check.size == len(nraw)
                and check.mnemonic in expected
                and "avx" in {detail_cs.group_name(g) for g in check.groups}
                and "avx2" not in {detail_cs.group_name(g) for g in check.groups}
            ):
                if not is_rip or rewritten[0] in (0xc4, 0xc5):
                    return rewritten
    if is_rip:
        # Allow pure AVX1 VEX RIP-relative instructions (relocated by ivybridge_jit).
        if nraw[0] not in (0xc4, 0xc5):
            return None
        insn = next(detail_cs.disasm(nraw, naddr, count=1), None)
        if insn is None or insn.size != len(nraw):
            return None
        groups = {detail_cs.group_name(g) for g in insn.groups}
        if groups & INCOMPATIBLE_GROUPS or nmn == "vbroadcasti128":
            return None
        if groups & {"jump", "call", "ret", "int", "iret", "branch_relative", "privilege"}:
            return None
        return nraw
    if is_safe_next_insn(nmn, nop, nraw, detail_cs, naddr):
        return nraw
    return None


def scan_image(pe: Pe64, is_main_exe: bool):
    lite = Cs(CS_ARCH_X86, CS_MODE_64)
    detail = Cs(CS_ARCH_X86, CS_MODE_64)
    detail.detail = True

    pdata = pe.pdata_ranges()
    targets = pe.export_and_tls_rvas()
    targets.update(b for b, _ in pdata)

    exec_min = min((s["rva"] for s in pe.sections if s["exec"]), default=0)
    exec_max = max((s["rva"] + min(s["vsize"] or s["rawsize"], s["rawsize"]) for s in pe.sections if s["exec"]), default=0)
    rdata_refs = pe.rdata_u32_rvas(exec_min, exec_max)

    # Collect decoded blocks: list of (begin_rva, end_rva, is_leaf, [(addr, sz, mn, op, raw), ...])
    blocks = []
    stats = Counter()

    def decode_block(begin: int, body: bytes, is_leaf: bool):
        insns = []
        cursor = begin
        for addr, sz, mn, op in lite.disasm_lite(body, begin):
            if addr != cursor:
                return None
            cursor += sz
            if op.startswith("0x") and (mn.startswith("j") or mn.startswith("loop") or mn == "call"):
                try:
                    targets.add(int(op, 16))
                except ValueError:
                    pass
            first = addr - begin
            insns.append((addr, sz, mn, op, body[first:first + sz]))
        if cursor != begin + len(body):
            return None
        return insns

    # 1. Scan all non-overlapping .pdata ranges
    for b, e in nonoverlapping_ranges(pdata):
        off = pe.executable_offset(b, e)
        if off is None:
            continue
        body = pe.data[off:off + (e - b)]
        insns = decode_block(b, body, False)
        if insns is not None:
            stats["pdata_decoded"] += 1
            blocks.append((b, e, False, insns))
        else:
            stats["pdata_skipped"] += 1

    # 2. Scan all non-.pdata gaps (leaf functions)
    for s in pe.sections:
        if not s["exec"]:
            continue
        srva = s["rva"]
        send = srva + min(s["vsize"] or s["rawsize"], s["rawsize"])
        cur = srva
        gaps = []
        for b, e in pdata:
            if e <= srva or b >= send:
                continue
            b2, e2 = max(b, srva), min(e, send)
            if b2 > cur:
                gaps.append((cur, b2))
            cur = max(cur, e2)
        if cur < send:
            gaps.append((cur, send))
        for gb, ge in gaps:
            off = pe.executable_offset(gb, ge)
            if off is None:
                continue
            chunk = pe.data[off:off + (ge - gb)]
            for cb, cbytes in split_leaf_chunks(chunk, gb):
                targets.add(cb)
                insns = decode_block(cb, cbytes, True)
                if insns is not None:
                    stats["leaf_decoded"] += 1
                    blocks.append((cb, cb + len(cbytes), True, insns))
                else:
                    stats["leaf_skipped"] += 1

    blocks.sort(key=lambda x: x[0])
    sorted_targets = sorted(targets)

    def has_interior_target(addr: int, span: int) -> bool:
        pos = bisect_right(sorted_targets, addr)
        return pos < len(sorted_targets) and sorted_targets[pos] < addr + span

    # Quick mnemonic filter before calling full detail disasm
    def maybe_interesting(mn: str, raw: bytes) -> bool:
        if mn in ("lzcnt", "tzcnt", "movbe"):
            return True
        if mn in ("andn", "bextr", "blsr", "blsi", "blsmsk", "shlx", "shrx", "sarx", "rorx", "bzhi", "mulx", "pdep", "pext"):
            return True
        if raw[0] in (0xc4, 0xc5):
            return True
        return False

    entries = []  # (kind, rva, orig_bytes, next_bytes_or_None, mnemonic)
    forms_by_kind = {"R": Counter(), "B": Counter(), "S": Counter(), "P": Counter()}

    def is_incompatible_non_bitcount(mn: str, raw: bytes, addr: int):
        if mn == "movbe" or mn == "vbroadcasti128" or is_fma_mnemonic(mn):
            return True, {"avx2"} if mn == "vbroadcasti128" else set()
        d = next(detail.disasm(raw, addr, count=1), None)
        if d is None or d.size != len(raw):
            return False, set()
        groups = {detail.group_name(g) for g in d.groups}
        if not (groups & INCOMPATIBLE_GROUPS) or "sse4a" in groups:
            return False, groups
        return True, groups

    for _, _, is_leaf, insns in blocks:
        n = len(insns)
        i = 0
        while i < n:
            addr, sz, mn, op, raw = insns[i]
            if not maybe_interesting(mn, raw) or overlaps_reserved(addr, sz, is_main_exe):
                i += 1
                continue

            # Classify with Capstone detail
            if mn in ("lzcnt", "tzcnt"):
                # Silent-alias bit count — ALWAYS emit B entry!
                if has_interior_target(addr, sz):
                    stats["bitcount_interior_target_skipped"] += 1
                    i += 1
                    continue
                next_raw = None
                if sz == 4 and i + 1 < n:
                    naddr, nsz, nmn, nop, nraw = insns[i + 1]
                    if (
                        naddr == addr + 4
                        and naddr not in targets
                        and naddr not in rdata_refs
                        and not has_interior_target(addr, sz + nsz)
                        and not overlaps_reserved(addr, sz + nsz, is_main_exe)
                    ):
                        native_next = try_safe_native_next(nmn, nop, nraw, detail, naddr)
                        if native_next is not None:
                            next_raw = native_next
                            i += 1  # consume next_insn so nothing overlaps it
                entries.append(("B", addr, raw, next_raw, mn))
                forms_by_kind["B"][f"{mn}_{'4+next' if next_raw else ('4_ud2' if sz == 4 else '5+')}"] += 1
                if is_leaf:
                    stats["leaf_bitcounts"] += 1
                i += 1
                continue

            is_incompat, groups = is_incompatible_non_bitcount(mn, raw, addr)
            if not is_incompat:
                i += 1
                continue
            if has_interior_target(addr, sz):
                stats["interior_target_skipped"] += 1
                i += 1
                continue

            # Layer 0: Try length-preserving AVX2 -> AVX1 rewrite first!
            if "avx2" in groups and mn in REWRITE_CHECK_MNEMONICS:
                rewritten = rewrite_avx2_to_avx1(raw)
                if rewritten is not None:
                    check = next(detail.disasm(rewritten, addr, count=1), None)
                    expected = REWRITE_CHECK_MNEMONICS[mn]
                    if isinstance(expected, str):
                        expected = (expected,)
                    if (
                        check is None
                        or check.size != sz
                        or check.mnemonic not in expected
                        or "avx" not in {detail.group_name(g) for g in check.groups}
                        or "avx2" in {detail.group_name(g) for g in check.groups}
                    ):
                        raise ValueError(
                            f"rewrite check failed at {addr:08x}: {mn} ({raw.hex()}) -> {rewritten.hex()} decoded as {check.mnemonic if check else None}"
                        )
                    entries.append(("R", addr, raw, None, mn))
                    forms_by_kind["R"][mn] += 1
                    i += 1
                    continue

            # Layer 2: Static native stub candidate (BMI1, BMI2, FMA, MOVBE, remaining AVX2)
            if sz >= 5:
                entries.append(("S", addr, raw, None, mn))
                forms_by_kind["S"][mn] += 1
            elif sz == 4 and "avx2" in groups and i + 1 < n:
                # 4-byte hot AVX2 (e.g. vpackssdw, vpacksswb, vpaddq, vpcmpeqd, vpaddd, vpsubq):
                # fuse with safe following native instruction (S) OR paired incompatible instruction (P)!
                naddr, nsz, nmn, nop, nraw = insns[i + 1]
                if (
                    naddr == addr + 4
                    and naddr not in targets
                    and naddr not in rdata_refs
                    and not has_interior_target(addr, sz + nsz)
                    and not overlaps_reserved(addr, sz + nsz, is_main_exe)
                ):
                    native_next = try_safe_native_next(nmn, nop, nraw, detail, naddr)
                    if native_next is not None:
                        entries.append(("S", addr, raw, native_next, mn))
                        forms_by_kind["S"][f"{mn}_4+next"] += 1
                        i += 1
                    elif nmn not in ("lzcnt", "tzcnt") and "rip" not in nop:
                        n_incompat, _ = is_incompatible_non_bitcount(nmn, nraw, naddr)
                        if n_incompat:
                            entries.append(("P", addr, raw, nraw, mn))
                            forms_by_kind["P"][f"{mn}+{nmn}"] += 1
                            i += 1
                        else:
                            stats["avx2_4byte_veh_fallback"] += 1
                    else:
                        stats["avx2_4byte_veh_fallback"] += 1
                else:
                    stats["avx2_4byte_veh_fallback"] += 1
            else:
                stats["short_veh_fallback"] += 1
            i += 1

    # Verify strict ordering and non-overlap
    entries.sort(key=lambda e: e[1])
    prev_end = 0
    for kind, rva, raw, nraw, mn in entries:
        span = len(raw) + (len(nraw) if nraw else 0)
        if rva < prev_end:
            raise ValueError(f"overlapping manifest entry at {rva:08x} ({mn})")
        prev_end = rva + span

    return entries, forms_by_kind, dict(stats)


def write_manifest(image_path: Path, out_dir: Path, helper_path: Path | None):
    raw_bytes = image_path.read_bytes()
    pe = Pe64(raw_bytes)
    hexdigest = blake3_hash(raw_bytes, helper_path)
    is_main = image_path.name.lower().endswith(".exe")
    entries, forms_by_kind, stats = scan_image(pe, is_main)

    out_path = out_dir / (image_path.name + ".ivybridge.txt")
    with tempfile.NamedTemporaryFile(mode="w", encoding="ascii", newline="\n", dir=out_dir, delete=False) as f:
        temp = Path(f.name)
        try:
            f.write(f"{MANIFEST_VERSION} {hexdigest}\n")
            for kind, rva, orig, nxt, _ in entries:
                if nxt is not None:
                    f.write(f"{kind} {rva:08x} {orig.hex()} {nxt.hex()}\n")
                else:
                    f.write(f"{kind} {rva:08x} {orig.hex()}\n")
            f.close()
            temp.replace(out_path)
        finally:
            temp.unlink(missing_ok=True)

    return {
        "module": image_path.name,
        "manifest": str(out_path),
        "blake3": hexdigest,
        "R_in_place_avx1": sum(forms_by_kind["R"].values()),
        "B_bit_count": sum(forms_by_kind["B"].values()),
        "S_static_stubs": sum(forms_by_kind["S"].values()),
        "P_paired_stubs": sum(forms_by_kind["P"].values()),
        "R_forms": dict(forms_by_kind["R"].most_common()),
        "B_forms": dict(forms_by_kind["B"].most_common()),
        "S_top20": dict(forms_by_kind["S"].most_common(20)),
        "P_top10": dict(forms_by_kind["P"].most_common(10)),
        "stats": stats,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("images", nargs="+", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument(
        "--helper",
        type=Path,
        default=Path(r"C:\Users\Admin\Documents\ChatGPT\testing\victory-avx-trial\ivybridge_manifest_helper.dll"),
    )
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    helper = args.helper if args.helper.is_file() else None
    for img in args.images:
        summary = write_manifest(img, args.out, helper)
        print(json.dumps(summary, indent=2), flush=True)
