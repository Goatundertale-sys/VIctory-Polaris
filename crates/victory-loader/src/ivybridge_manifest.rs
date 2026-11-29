//! Applies verified Ivy Bridge compatibility manifests (v1 and v2):
//!
//! * `R` entries: length-preserving AVX2 -> AVX1 in-place rewrites applied to
//!   `PreparedImage::bytes` before mapping.
//! * `B` entries: silent-alias `LZCNT`/`TZCNT` sites patched at `load()` time
//!   to native Ivy Bridge stubs (or `UD2` + VEH side-table for rare 4-byte sites).
//! * `S` entries: `>= 5`-byte (or safely fused 4-byte) `BMI1`/`BMI2`/`FMA3`/`MOVBE`/`AVX2`
//!   sites patched at `load()` time to native Ivy Bridge stubs.
//! * `P` entries: back-to-back incompatible instruction pairs patched to a single native stub.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use victory_pe::ImageInfo;

use crate::PreparedImage;
use crate::ivybridge_bit_count::BitCount;
use crate::ivybridge_jit::StubSlab;

const SIG_V1: &str = "victory-ivybridge-rewrite-v1 ";
const SIG_V2: &str = "victory-ivybridge-native-v2 ";
const EXECUTE: u32 = 0x2000_0000;

#[derive(Clone, Debug)]
pub(crate) enum RuntimeSiteKind {
    /// Silent-alias `LZCNT`/`TZCNT` site, optionally fused with a safe native next instruction.
    BitCount { next_native: Option<Vec<u8>> },
    /// Incompatible instruction eligible for native stub, optionally fused with a safe native next instruction.
    Stub { next_native: Option<Vec<u8>> },
    /// Pair of back-to-back incompatible instructions.
    Pair { second: Vec<u8> },
}

#[derive(Clone, Debug)]
pub(crate) struct RuntimeSite {
    pub(crate) rva: u32,
    pub(crate) orig: Vec<u8>,
    pub(crate) kind: RuntimeSiteKind,
}

#[derive(Clone, Debug)]
pub(crate) struct IvyBridgeLoadPlan {
    pub(crate) module_name: String,
    pub(crate) sites: Vec<RuntimeSite>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IvyBridgePrepareReport {
    pub rewrites: usize,
    pub bitcounts: usize,
    pub stubs: usize,
    pub pairs: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IvyBridgeInstallReport {
    pub bitcount_stubs: usize,
    pub bitcount_ud2: usize,
    pub insn_stubs: usize,
    pub pair_stubs: usize,
    pub veh_fallback: usize,
    pub slab_bytes: usize,
}

fn decode_hex_bytes(hex: &str, max_len: usize) -> Result<Vec<u8>> {
    ensure!(
        !hex.is_empty() && hex.len().is_multiple_of(2) && hex.len() / 2 <= max_len,
        "invalid hex instruction length ({})",
        hex.len()
    );
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair).context("non-ASCII hex digits")?;
        out.push(u8::from_str_radix(s, 16).context("invalid hex byte")?);
    }
    Ok(out)
}

impl PreparedImage {
    /// Applies the optional Ivy Bridge manifest for `source` from
    /// `VICTORY_IVYBRIDGE_MANIFESTS`.
    pub fn apply_ivybridge_requested(&mut self, source: &Path) -> Result<Option<IvyBridgePrepareReport>> {
        let Some(directory) =
            std::env::var_os("VICTORY_IVYBRIDGE_MANIFESTS").filter(|dir| !dir.is_empty())
        else {
            return Ok(None);
        };
        let file_name = source
            .file_name()
            .context("title image has no file name")?;
        let mut manifest_name = file_name.to_owned();
        manifest_name.push(".ivybridge.txt");
        let path = Path::new(&directory).join(manifest_name);
        let manifest = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        let mod_name = file_name.to_string_lossy().into_owned();
        self.apply_ivybridge_manifest(&mod_name, &manifest)
            .map(Some)
            .with_context(|| format!("applying {}", path.display()))
    }

    pub(crate) fn apply_ivybridge_manifest(
        &mut self,
        module_name: &str,
        manifest: &str,
    ) -> Result<IvyBridgePrepareReport> {
        let mut rows = manifest.lines();
        let header = rows.next().context("empty ivybridge manifest")?;
        let (is_v2, digest) = if let Some(d) = header.strip_prefix(SIG_V2) {
            (true, d)
        } else if let Some(d) = header.strip_prefix(SIG_V1) {
            (false, d)
        } else {
            anyhow::bail!("unsupported ivybridge manifest header");
        };
        ensure!(
            digest == self.original_hash.to_hex().as_str(),
            "manifest BLAKE3 does not match original image"
        );

        let mut rewrites: Vec<(usize, usize, [u8; 15])> = Vec::new();
        let mut runtime_sites: Vec<RuntimeSite> = Vec::new();
        let mut report = IvyBridgePrepareReport::default();
        let mut previous_end = 0u32;

        for (index, row) in rows.enumerate() {
            let line = index + 2;
            if row.is_empty() {
                continue;
            }
            let (kind, rva_hex, orig_hex, extra_hex) = if is_v2 {
                let mut parts = row.split(' ');
                let kind = parts.next().with_context(|| format!("missing kind at line {line}"))?;
                let rva_hex = parts.next().with_context(|| format!("missing RVA at line {line}"))?;
                let orig_hex = parts.next().with_context(|| format!("missing bytes at line {line}"))?;
                let extra_hex = parts.next();
                ensure!(parts.next().is_none(), "extra token at line {line}");
                (kind, rva_hex, orig_hex, extra_hex)
            } else {
                let (rva_hex, orig_hex) = row
                    .split_once(' ')
                    .with_context(|| format!("missing RVA or bytes at line {line}"))?;
                ("R", rva_hex, orig_hex, None)
            };

            ensure!(rva_hex.len() == 8, "invalid RVA width at line {line}");
            let rva = u32::from_str_radix(rva_hex, 16)
                .with_context(|| format!("invalid RVA at line {line}"))?;
            let orig = decode_hex_bytes(orig_hex, 15)
                .with_context(|| format!("invalid orig bytes at line {line}"))?;
            let extra = match extra_hex {
                Some(h) => Some(
                    decode_hex_bytes(h, 15)
                        .with_context(|| format!("invalid next bytes at line {line}"))?,
                ),
                None => None,
            };

            let span = orig.len() + extra.as_ref().map_or(0, Vec::len);
            let end = rva
                .checked_add(span as u32)
                .context("instruction RVA overflow")?;
            ensure!(
                rva >= previous_end,
                "unordered or overlapping instruction at line {line} (rva={rva:#x} prev_end={previous_end:#x})"
            );
            previous_end = end;

            let file_at = self
                .info
                .rva_to_file_offset(rva)
                .with_context(|| format!("instruction at {rva:#x} is not file-backed"))?
                as usize;
            let section = self
                .info
                .sections
                .iter()
                .find(|s| {
                    let backed = if s.virtual_size == 0 {
                        s.file_size
                    } else {
                        s.virtual_size.min(s.file_size)
                    };
                    s.characteristics & EXECUTE != 0 && rva >= s.rva && end - s.rva <= backed
                })
                .with_context(|| {
                    format!("instruction at {rva:#x} is outside executable file-backed data")
                })?;
            ensure!(
                file_at == section.file_offset as usize + (rva - section.rva) as usize,
                "ambiguous executable range at {rva:#x}"
            );
            let current = self
                .bytes
                .get(file_at..file_at + orig.len())
                .context("instruction extends past the image file")?;
            ensure!(
                current == orig.as_slice(),
                "instruction bytes differ at {rva:#x}"
            );

            match kind {
                "R" => {
                    ensure!(extra.is_none(), "unexpected extra bytes on R at line {line}");
                    let mut replacement = [0u8; 15];
                    replacement[..orig.len()].copy_from_slice(&orig);
                    ensure!(
                        crate::ivybridge_rewrite::rewrite(&mut replacement[..orig.len()]),
                        "unsupported Layer-0 rewrite at {rva:#x}"
                    );
                    rewrites.push((file_at, orig.len(), replacement));
                    report.rewrites += 1;
                }
                "B" => {
                    ensure!(
                        crate::ivybridge_bit_count::decode(&orig)
                            .is_some_and(|bc| bc.len() == orig.len()),
                        "invalid bitcount instruction at {rva:#x}"
                    );
                    runtime_sites.push(RuntimeSite {
                        rva,
                        orig,
                        kind: RuntimeSiteKind::BitCount { next_native: extra },
                    });
                    report.bitcounts += 1;
                }
                "S" => {
                    runtime_sites.push(RuntimeSite {
                        rva,
                        orig,
                        kind: RuntimeSiteKind::Stub { next_native: extra },
                    });
                    report.stubs += 1;
                }
                "P" => {
                    let second = extra.with_context(|| format!("P entry missing second insn at line {line}"))?;
                    runtime_sites.push(RuntimeSite {
                        rva,
                        orig,
                        kind: RuntimeSiteKind::Pair { second },
                    });
                    report.pairs += 1;
                }
                _ => anyhow::bail!("unknown manifest entry kind '{kind}' at line {line}"),
            }
        }

        rewrites.sort_unstable_by_key(|&(at, _, _)| at);
        ensure!(
            rewrites.windows(2).all(|p| p[0].0 + p[0].1 <= p[1].0),
            "rewrites overlap in image file"
        );
        for (at, len, replacement) in &rewrites {
            self.bytes[*at..*at + *len].copy_from_slice(&replacement[..*len]);
        }
        if !rewrites.is_empty() {
            self.ivybridge_manifest_hash = Some(blake3::hash(manifest.as_bytes()));
        }
        if !runtime_sites.is_empty() {
            self.ivybridge_plan = Some(Arc::new(IvyBridgeLoadPlan {
                module_name: module_name.to_owned(),
                sites: runtime_sites,
            }));
        }
        Ok(report)
    }
}

/// Patches a freshly mapped image's executable section(s) with native Ivy Bridge
/// stubs (`B`, `S`, `P`) and registers any remaining 4-byte `UD2` bit-count sites
/// in the Tier-1 VEH table. Must be called before any code of the image runs.
#[cfg(windows)]
pub(crate) unsafe fn install_runtime_stubs(
    image_base: usize,
    info: &ImageInfo,
    plan: &IvyBridgeLoadPlan,
) -> Result<IvyBridgeInstallReport> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if plan.sites.is_empty() || !crate::ivybridge_emu::enabled() {
        return Ok(IvyBridgeInstallReport::default());
    }

    let t0 = Instant::now();
    let image_end = image_base + info.size_of_image as usize;

    // 1. Temporarily unprotect all executable sections once (fast batch patch).
    let mut restored: Vec<(usize, usize, u32)> = Vec::new();
    for s in &info.sections {
        if s.characteristics & EXECUTE == 0 {
            continue;
        }
        let len = (if s.virtual_size == 0 {
            s.file_size
        } else {
            s.virtual_size
        }) as usize;
        if len == 0 {
            continue;
        }
        let addr = image_base + s.rva as usize;
        let mut old = 0u32;
        // SAFETY: mapped executable section of our freshly loaded image.
        if unsafe { VirtualProtect(addr as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
            for (a, l, o) in restored {
                let mut ig = 0u32;
                unsafe { VirtualProtect(a as *const _, l, o, &mut ig) };
            }
            anyhow::bail!(
                "VirtualProtect(.text {addr:#x}+{len:#x}) failed: {}",
                std::io::Error::last_os_error()
            );
        }
        restored.push((addr, len, old));
    }

    // 2. Allocate initial stub slab near this image.
    let initial_cap = (plan.sites.len() * 68).clamp(256 * 1024, 24 * 1024 * 1024);
    let mut slab = StubSlab::allocate_near(image_base, image_end, initial_cap);
    let mut report = IvyBridgeInstallReport::default();
    let mut ud2_entries: Vec<(usize, BitCount)> = Vec::new();

    // Helper that ensures at least 256 bytes remain in current slab (allocating another if full).
    let ensure_slab = |slab: &mut Option<StubSlab>, total_slab: &mut usize| -> bool {
        if let Some(s) = slab.as_ref()
            && s.remaining() >= 256
        {
            return true;
        }
        if let Some(old_slab) = slab.take() {
            *total_slab += old_slab.seal();
        }
        *slab = StubSlab::allocate_near(image_base, image_end, 16 * 1024 * 1024);
        slab.is_some()
    };

    let patch_jump = |at: usize, span: usize, to: usize| -> bool {
        let Some(jmp) = crate::console_insn::jump(at, to) else {
            return false;
        };
        // SAFETY: executable section is temporarily RW and `span >= 5`.
        unsafe {
            let dst = std::slice::from_raw_parts_mut(at as *mut u8, span);
            dst[..5].copy_from_slice(&jmp);
            dst[5..].fill(0x90);
        }
        true
    };

    for site in &plan.sites {
        let addr = image_base + site.rva as usize;
        // SAFETY: validated inside mapped executable section.
        let live_orig = unsafe { std::slice::from_raw_parts(addr as *const u8, site.orig.len()) };
        if live_orig != site.orig.as_slice() {
            // Skip any site already touched by another patch (e.g. native_1440p).
            continue;
        }

        match &site.kind {
            RuntimeSiteKind::BitCount { next_native } => {
                let Some(bc) = crate::ivybridge_bit_count::decode(&site.orig) else {
                    continue;
                };
                let span = site.orig.len() + next_native.as_ref().map_or(0, Vec::len);
                let mut stubbed = false;
                if span >= 5 && ensure_slab(&mut slab, &mut report.slab_bytes) {
                    if let Some(s) = slab.as_mut() {
                        let stub_addr = s.next_addr();
                        if let Some(body) = crate::ivybridge_jit::build_bitcount_stub(
                            bc,
                            addr,
                            stub_addr,
                            next_native.as_deref(),
                        ) && let Some(emitted) = s.emit(&body)
                            && patch_jump(addr, span, emitted)
                        {
                            report.bitcount_stubs += 1;
                            stubbed = true;
                        }
                    }
                }
                if !stubbed {
                    // Mandatory UD2 fallback so Ivy Bridge NEVER silently runs BSR/BSF!
                    // SAFETY: executable section is RW and `orig.len() >= 4`.
                    unsafe {
                        let dst = std::slice::from_raw_parts_mut(addr as *mut u8, site.orig.len());
                        dst[0] = 0x0f;
                        dst[1] = 0x0b;
                        dst[2..].fill(0x90);
                    }
                    ud2_entries.push((addr, bc));
                    report.bitcount_ud2 += 1;
                }
            }
            RuntimeSiteKind::Stub { next_native } => {
                let span = site.orig.len() + next_native.as_ref().map_or(0, Vec::len);
                let mut stubbed = false;
                if span >= 5 && ensure_slab(&mut slab, &mut report.slab_bytes) {
                    if let Some(s) = slab.as_mut() {
                        let stub_addr = s.next_addr();
                        if let Some(body) = crate::ivybridge_jit::build_insn_stub(
                            &site.orig,
                            addr,
                            stub_addr,
                            next_native.as_deref(),
                        ) && let Some(emitted) = s.emit(&body)
                            && patch_jump(addr, span, emitted)
                        {
                            report.insn_stubs += 1;
                            stubbed = true;
                        }
                    }
                }
                if !stubbed {
                    report.veh_fallback += 1;
                }
            }
            RuntimeSiteKind::Pair { second } => {
                let span = site.orig.len() + second.len();
                let mut stubbed = false;
                if span >= 5 && ensure_slab(&mut slab, &mut report.slab_bytes) {
                    if let Some(s) = slab.as_mut() {
                        let stub_addr = s.next_addr();
                        if let Some(body) = crate::ivybridge_jit::build_pair_stub(
                            &site.orig,
                            second,
                            addr,
                            stub_addr,
                        ) && let Some(emitted) = s.emit(&body)
                            && patch_jump(addr, span, emitted)
                        {
                            report.pair_stubs += 1;
                            stubbed = true;
                        }
                    }
                }
                if !stubbed {
                    report.veh_fallback += 1;
                }
            }
        }
    }

    // 3. Seal final stub slab (W^X), register UD2 bitcount table, restore .text protection & flush icache.
    if let Some(s) = slab.take() {
        report.slab_bytes += s.seal();
    }
    crate::ivybridge_emu::register_ud2_bitcounts(&ud2_entries);
    for (addr, len, old) in restored {
        let mut ignored = 0u32;
        // SAFETY: restoring original section protections and flushing icache.
        unsafe {
            VirtualProtect(addr as *const _, len, old, &mut ignored);
            FlushInstructionCache(GetCurrentProcess(), addr as *const _, len);
        }
    }

    let ms = t0.elapsed().as_millis();
    tracing::info!(
        module = %plan.module_name,
        bitcount_stubs = report.bitcount_stubs,
        bitcount_ud2 = report.bitcount_ud2,
        insn_stubs = report.insn_stubs,
        pair_stubs = report.pair_stubs,
        veh_fallback = report.veh_fallback,
        slab_kb = report.slab_bytes >> 10,
        elapsed_ms = ms,
        "ivybridge native stubs installed"
    );
    eprintln!(
        "ivybridge      {} -> {} bitcount stubs ({} ud2), {} insn stubs, {} pair stubs, {} veh fallback ({} KiB slab, {} ms)",
        plan.module_name,
        report.bitcount_stubs,
        report.bitcount_ud2,
        report.insn_stubs,
        report.pair_stubs,
        report.veh_fallback,
        report.slab_bytes >> 10,
        ms
    );
    Ok(report)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn validates_v1_and_v2_manifests_before_writing() {
        let mut original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let info = victory_pe::ImageInfo::parse(&original).unwrap();
        let rva = info.entry_rva;
        let at = info.rva_to_file_offset(rva).unwrap() as usize;
        // Put vpxor ymm0,ymm0,ymm0 (4B) + tzcnt rax,rcx (5B) + shrx r8,r9,r10 (5B)
        original[at..at + 4].copy_from_slice(&[0xc5, 0xfd, 0xef, 0xc0]);
        original[at + 4..at + 9].copy_from_slice(&[0xf3, 0x48, 0x0f, 0xbc, 0xc1]);
        original[at + 9..at + 14].copy_from_slice(&[0xc4, 0x42, 0xab, 0xf7, 0xc1]);
        let mut image = crate::prepare(&original).unwrap();
        let before = image.file_name();
        let v2 = format!(
            "{SIG_V2}{}\nR {:08x} c5fdefc0\nB {:08x} f3480fbcc1\nS {:08x} c442abf7c1\n",
            image.original_hash,
            rva,
            rva + 4,
            rva + 9,
        );
        let rep = image.apply_ivybridge_manifest("test.exe", &v2).unwrap();
        assert_eq!(rep.rewrites, 1);
        assert_eq!(rep.bitcounts, 1);
        assert_eq!(rep.stubs, 1);
        assert_eq!(&image.bytes[at..at + 4], &[0xc5, 0xfc, 0x57, 0xc0]);
        assert_ne!(image.file_name(), before);
        assert_eq!(image.ivybridge_plan.as_ref().unwrap().sites.len(), 2);
    }
}
