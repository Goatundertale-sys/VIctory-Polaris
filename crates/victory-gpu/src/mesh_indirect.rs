//! GPU indirect mesh argument converter for Polaris / non-MeshShader GPUs.
//! Converts 12-byte (or strided) DispatchMesh indirect records into paired
//! `Dispatch(g.x, 1, 1)` + `DrawInstanced(vertices, g.x, 0, 0)` arguments
//! entirely on the GPU without CPU readbacks, bounded by per-list work budgets.

use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host, transition};

/// Maximum scratch bytes reserved per indirect mesh record (8 MiB default,
/// overridable via `VICTORY_MESH_INDIRECT_MB`).
pub(crate) fn scratch_limit() -> u64 {
    static BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| {
        std::env::var("VICTORY_MESH_INDIRECT_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map_or(8, |mb| mb.clamp(1, 32))
            << 20
    })
}

/// 64-byte slot per converted indirect mesh command:
/// - `0..12`: `Dispatch(x, 1, 1)`
/// - `12..28`: `DrawInstanced(vertices, x, 0, 0)`
/// - `28..32`: status/reason code (`0` = ok)
/// - `32..48`: raw `(g.x, g.y, g.z, capacity)`
pub(crate) const ARGUMENT_STRIDE: u64 = 64;
pub(crate) const DRAW_OFFSET: u64 = 12;
pub(crate) const BUDGET: u32 = 1 << 27;
pub(crate) const GROUP_COST: u32 = 1024;

/// Enabled by default on GPUs without native Mesh Shaders (disable with
/// `VICTORY_MESH_INDIRECT=0`).
pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(test)
        || *ON.get_or_init(|| {
            std::env::var("VICTORY_MESH_INDIRECT").map_or(true, |v| v.trim() != "0")
        })
}

/// Supports any 4-byte-aligned mesh indirect command (`kind == 10`, `stride >= 12`),
/// up to 64 records per `ExecuteIndirect` call (counted or uncounted).
pub(crate) fn shape(kind: u32, stride: u32, max: u32) -> bool {
    kind == 10 && stride >= 12 && stride.is_multiple_of(4) && (1..=64).contains(&max)
}

pub(crate) fn limits(record_bytes: u64, vertices: u32) -> Option<u32> {
    if record_bytes == 0 || vertices == 0 || vertices > BUDGET {
        return None;
    }
    let groups = (scratch_limit() / record_bytes)
        .min(65535)
        .min(u64::from(BUDGET / vertices.max(GROUP_COST)));
    (groups > 0).then_some(groups as u32)
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=6,b0), UAV(u0), UAV(u1), UAV(u2), SRV(t0)"
cbuffer Constants : register(b0) {
    uint capacity;
    uint vertices;
    uint limit;
    uint input_offset;
    uint output_offset;
    uint has_count_index; // bit 31: has count buffer; bits 0..30: record index + count_offset_dwords<<8
}
RWByteAddressBuffer input : register(u0);
RWByteAddressBuffer output : register(u1);
RWByteAddressBuffer budget : register(u2);
ByteAddressBuffer count_buf : register(t0);

[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    output.Store3(output_offset + 0, uint3(0, 1, 1));
    output.Store4(output_offset + 12, uint4(0, 0, 0, 0));
    if ((has_count_index & 0x80000000u) != 0) {
        uint rec_idx = has_count_index & 0xffu;
        uint cnt_off = ((has_count_index >> 8) & 0x007fffffu) * 4u;
        uint active_cnt = count_buf.Load(cnt_off);
        if (rec_idx >= active_cnt) {
            output.Store(output_offset + 28, 6);
            return;
        }
    }
    uint3 g = input.Load3(input_offset);
    output.Store4(output_offset + 32, uint4(g, capacity));
    output.Store(output_offset + 28, 1); // empty work
    if (g.x == 0 || g.y == 0 || g.z == 0) return;
    output.Store(output_offset + 28, 2); // unsupported dimensions
    if (g.y != 1 || g.z != 1) return;
    // Clamp oversize requests to capacity rather than dropping whole meshes when close,
    // unless wildly out of range (> 65535, indicating uninitialized memory).
    if (g.x > 65535u) {
        output.Store(output_offset + 28, 3);
        return;
    }
    uint gx = min(g.x, capacity);
    output.Store(output_offset + 28, 4); // budget/cost limit
    uint unit = max(vertices, 1024u);
    if (unit > limit || gx > limit / unit) return;
    uint cost = gx * unit;
    uint before = budget.Load(0);
    [loop] for (uint attempt = 0; attempt < 8; ++attempt) {
        if (before > limit || cost > limit - before) return;
        uint observed;
        budget.InterlockedCompareExchange(0, before, before + cost, observed);
        if (observed == before) {
            output.Store3(output_offset + 0, uint3(gx, 1, 1));
            output.Store4(output_offset + 12, uint4(vertices, gx, 0, 0));
            output.Store(output_offset + 28, 0);
            return;
        }
        before = observed;
    }
    output.Store(output_offset + 28, 5); // bounded CAS contention
}
"#;

pub(crate) struct Converter {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

pub(crate) fn converter() -> Option<&'static Converter> {
    static VALUE: std::sync::OnceLock<Option<Converter>> = std::sync::OnceLock::new();
    VALUE
        .get_or_init(|| {
            make(&host()?.device)
                .map_err(|e| {
                    tracing::warn!(error = %e, "indirect mesh argument converter unavailable");
                })
                .ok()
        })
        .as_ref()
}

fn make(device: &ID3D12Device) -> windows::core::Result<Converter> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: source and output pointers live through compilation.
    unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("mesh-indirect"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )?;
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: live blob; its embedded root signature matches the shader.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(Converter { root, pso })
    }
}

pub(crate) struct CrossConvertItem {
    pub(crate) input_base: u64,
    pub(crate) input_offset: u32,
    pub(crate) output_offset: u32,
    pub(crate) capacity: u32,
    pub(crate) vertices: u32,
    pub(crate) count_srv: Option<(u64, u32, u32)>, // (base_va, offset_bytes, record_idx)
}

impl Converter {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(
        &self,
        list: &HostList,
        input: u64,
        input_offset: u32,
        output: &ID3D12Resource,
        output_offset: u32,
        budget: u64,
        capacity: u32,
        vertices: u32,
        count_srv: Option<(u64, u32, u32)>, // (base_va, offset_bytes, record_idx)
    ) {
        let count_flag = match count_srv {
            Some((_, off_bytes, idx)) => {
                0x8000_0000 | (((off_bytes / 4) & 0x007f_ffff) << 8) | (idx & 0xff)
            }
            None => 0,
        };
        let count_va = count_srv.map_or(input, |(va, _, _)| va);
        let values = [
            capacity,
            vertices,
            BUDGET,
            input_offset,
            output_offset,
            count_flag,
        ];
        let l = &list.list;
        // SAFETY: validated addresses and live resources retained by caller.
        unsafe {
            let uav = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
                },
            };
            l.ResourceBarrier(&[uav]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.pso);
            l.SetComputeRoot32BitConstants(0, 6, values.as_ptr().cast(), 0);
            l.SetComputeRootUnorderedAccessView(1, input);
            l.SetComputeRootUnorderedAccessView(2, output.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(3, budget);
            l.SetComputeRootShaderResourceView(4, count_va);
            l.Dispatch(1, 1, 1);
            l.ResourceBarrier(&[transition(
                output,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            )]);
        }
    }

    /// Batched converter: binds root signature, PSO and buffer views ONCE for
    /// `items` (`(input_offset, output_offset, record_idx)`), emitting only one
    /// pre-UAV barrier and one `UAV -> INDIRECT_ARGUMENT` transition for the
    /// entire batch.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_batch(
        &self,
        list: &HostList,
        input: u64,
        output: &ID3D12Resource,
        budget: u64,
        capacity: u32,
        vertices: u32,
        count_srv: Option<(u64, u32)>, // (base_va, offset_bytes)
        items: &[(u32, u32, u32)],     // (input_offset, output_offset, record_idx)
    ) {
        if items.is_empty() {
            return;
        }
        let count_va = count_srv.map_or(input, |(va, _)| va);
        let l = &list.list;
        // SAFETY: validated addresses and live resources retained by caller.
        unsafe {
            let uav = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
                },
            };
            l.ResourceBarrier(&[uav]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.pso);
            l.SetComputeRootUnorderedAccessView(1, input);
            l.SetComputeRootUnorderedAccessView(2, output.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(3, budget);
            l.SetComputeRootShaderResourceView(4, count_va);
            for &(input_offset, output_offset, idx) in items {
                let count_flag = match count_srv {
                    Some((_, off_bytes)) => {
                        0x8000_0000 | (((off_bytes / 4) & 0x007f_ffff) << 8) | (idx & 0xff)
                    }
                    None => 0,
                };
                let values = [
                    capacity,
                    vertices,
                    BUDGET,
                    input_offset,
                    output_offset,
                    count_flag,
                ];
                l.SetComputeRoot32BitConstants(0, 6, values.as_ptr().cast(), 0);
                l.Dispatch(1, 1, 1);
            }
            l.ResourceBarrier(&[transition(
                output,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            )]);
        }
    }

    /// Cross-call batched converter: binds root signature, PSO, `output`, and `budget`
    /// ONCE across consecutive `ExecuteIndirect(MESH)` calls, rebinding `input` or
    /// `count_srv` only when they change, and emitting a single pre-UAV barrier and a
    /// single `UAV -> INDIRECT_ARGUMENT` barrier for the entire batch.
    pub(crate) fn record_cross_batch(
        &self,
        list: &HostList,
        output: &ID3D12Resource,
        budget: u64,
        items: &[CrossConvertItem],
    ) {
        if items.is_empty() {
            return;
        }
        let l = &list.list;
        // SAFETY: validated addresses and live resources retained by caller.
        unsafe {
            let uav = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()),
                },
            };
            l.ResourceBarrier(&[uav]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.pso);
            l.SetComputeRootUnorderedAccessView(2, output.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(3, budget);
            let mut last_input: u64 = 0;
            let mut last_count: u64 = 0;
            for item in items {
                if item.input_base != last_input {
                    l.SetComputeRootUnorderedAccessView(1, item.input_base);
                    last_input = item.input_base;
                }
                let count_va = item.count_srv.map_or(item.input_base, |(va, _, _)| va);
                if count_va != last_count {
                    l.SetComputeRootShaderResourceView(4, count_va);
                    last_count = count_va;
                }
                let count_flag = match item.count_srv {
                    Some((_, off_bytes, idx)) => {
                        0x8000_0000 | (((off_bytes / 4) & 0x007f_ffff) << 8) | (idx & 0xff)
                    }
                    None => 0,
                };
                let values = [
                    item.capacity,
                    item.vertices,
                    BUDGET,
                    item.input_offset,
                    item.output_offset,
                    count_flag,
                ];
                l.SetComputeRoot32BitConstants(0, 6, values.as_ptr().cast(), 0);
                l.Dispatch(1, 1, 1);
            }
            l.ResourceBarrier(&[transition(
                output,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            )]);
        }
    }
}

pub(crate) fn done(list: &HostList, output: &ID3D12Resource) {
    // SAFETY: the recorded indirect passes consumed this owned buffer.
    unsafe {
        list.list.ResourceBarrier(&[transition(
            output,
            D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mesh_indirect_shape_and_capacity_are_bounded() {
        assert!(super::shape(10, 12, 1));
        assert!(super::shape(10, 16, 4));
        assert!(!super::shape(0, 12, 1));
        assert!(!super::shape(10, 10, 1));
        assert!(!super::shape(10, 12, 0));
        assert!(!super::shape(10, 12, 65));
        assert!(super::limits(3584, 192).unwrap() >= 1170);
        assert_eq!(super::limits(0, 3), None);
        assert_eq!(super::limits(super::scratch_limit() + 1, 3), None);
        assert_eq!(super::limits(64, 0), None);
        assert_eq!(super::limits(64, u32::MAX), None);
    }
}
