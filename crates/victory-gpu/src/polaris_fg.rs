//! Native Polaris Spatial Upscaler (CAS), Compute Optical-Flow Frame Generation
//! (`2x` / `3x` / `4x` / `adaptive`), high-resolution sub-frame pacing, tearing
//! swapchain support, and zero-diagnostics periodic PNG frame snapshots.
//!
//! Designed specifically for AMD Radeon RX 580 2048SP (Polaris / GCN4, Wave64,
//! no Windows HAGS, no AI hardware, no external DLLs).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::s;

use crate::host::{Host, HostList, transition};
use crate::telemetry::{POLARIS_FG_MULTIPLIER, POLARIS_FG_US, POLARIS_GENERATED_FRAMES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FgMode {
    Off,
    Fixed(u32),
    Adaptive,
}

impl FgMode {
    pub fn from_env() -> Self {
        static MODE: OnceLock<FgMode> = OnceLock::new();
        *MODE.get_or_init(|| {
            let raw = std::env::var("VICTORY_POLARIS_FG").unwrap_or_default();
            match raw.trim().to_ascii_lowercase().as_str() {
                "" | "0" | "off" | "none" | "1" | "1x" => FgMode::Off,
                "2" | "2x" => FgMode::Fixed(2),
                "3" | "3x" => FgMode::Fixed(3),
                "4" | "4x" => FgMode::Fixed(4),
                "adaptive" | "auto" => FgMode::Adaptive,
                _ => FgMode::Off,
            }
        })
    }
}

/// Minimum rendered FPS below which Frame Generation pauses (`VICTORY_POLARIS_FG_MIN_FPS`,
/// default `1.5`, clamped to `0.3..=10.0`). Lowering to `~0.8` prevents jarring FG-off
/// drops during brief open-world HDD pagefile stutters while still pausing on real freezes.
pub fn fg_min_fps() -> f64 {
    static MIN_FPS: OnceLock<f64> = OnceLock::new();
    *MIN_FPS.get_or_init(|| {
        std::env::var("VICTORY_POLARIS_FG_MIN_FPS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map_or(1.5, |v| v.clamp(0.3, 10.0))
    })
}

/// Contrast Adaptive Sharpening strength (`0.0` = off, `0.0..=1.0` = active).
pub fn cas_strength() -> f32 {
    static CAS: OnceLock<f32> = OnceLock::new();
    *CAS.get_or_init(|| {
        std::env::var("VICTORY_POLARIS_CAS")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v > 0.001)
            .map_or(0.0, |v| v.clamp(0.0, 1.0))
    })
}

fn snap_dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os("VICTORY_POLARIS_SNAP_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
    .as_ref()
}

fn snap_every() -> Duration {
    static EVERY: OnceLock<Duration> = OnceLock::new();
    *EVERY.get_or_init(|| {
        let secs = std::env::var("VICTORY_POLARIS_SNAP_EVERY_S")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(15)
            .max(2);
        Duration::from_secs(secs)
    })
}

/// Queries DXGI tearing support (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`) once.
pub fn tearing_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        if std::env::var_os("VICTORY_POLARIS_TEARING").is_some_and(|v| v == "0") {
            return false;
        }
        // SAFETY: standard DXGI feature query on a temporary factory.
        let ok = unsafe {
            CreateDXGIFactory2::<IDXGIFactory5>(DXGI_CREATE_FACTORY_FLAGS(0))
                .ok()
                .is_some_and(|f5| {
                    let mut allow: i32 = 0;
                    f5.CheckFeatureSupport(
                        DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                        (&raw mut allow).cast(),
                        size_of::<i32>() as u32,
                    )
                    .is_ok()
                        && allow != 0
                })
        };
        tracing::info!(supported = ok, "Polaris DXGI tearing support");
        ok
    })
}

const HLSL_SHADERS: &str = r#"
#define RS "RootConstants(num32BitConstants=8,b0), DescriptorTable(SRV(t0,numDescriptors=4)), DescriptorTable(UAV(u0,numDescriptors=2)), StaticSampler(s0,filter=FILTER_MIN_MAG_MIP_LINEAR,addressU=TEXTURE_ADDRESS_CLAMP,addressV=TEXTURE_ADDRESS_CLAMP,addressW=TEXTURE_ADDRESS_CLAMP)"

cbuffer Params : register(b0) {
    uint2 full_size;
    uint2 quarter_size;
    uint2 mv_size;
    float alpha;
    float cas_amount;
};

Texture2D<float4> srv0 : register(t0);
Texture2D<float4> srv1 : register(t1);
Texture2D<float4> srv2 : register(t2);
SamplerState lin_clamp : register(s0);

RWTexture2D<float4> uav0 : register(u0);
RWTexture2D<float4> uav1 : register(u1);

float luma_of(float3 c) {
    return dot(c, float3(0.299, 0.587, 0.114));
}

// Pass 1: Downsamples prev & curr full-res frames into quarter-res (luma, edge, hud_static, 1).
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void cs_luma_pyramid(uint3 id : SV_DispatchThreadID) {
    if (id.x >= quarter_size.x || id.y >= quarter_size.y) return;
    float2 uv = (float2(id.xy) + 0.5) / float2(quarter_size);
    float2 texel = 1.0 / float2(full_size);

    float3 p0 = srv0.SampleLevel(lin_clamp, uv + float2(-texel.x, -texel.y), 0).rgb;
    float3 p1 = srv0.SampleLevel(lin_clamp, uv + float2( texel.x, -texel.y), 0).rgb;
    float3 p2 = srv0.SampleLevel(lin_clamp, uv + float2(-texel.x,  texel.y), 0).rgb;
    float3 p3 = srv0.SampleLevel(lin_clamp, uv + float2( texel.x,  texel.y), 0).rgb;
    float3 p_avg = 0.25 * (p0 + p1 + p2 + p3);

    float3 c0 = srv1.SampleLevel(lin_clamp, uv + float2(-texel.x, -texel.y), 0).rgb;
    float3 c1 = srv1.SampleLevel(lin_clamp, uv + float2( texel.x, -texel.y), 0).rgb;
    float3 c2 = srv1.SampleLevel(lin_clamp, uv + float2(-texel.x,  texel.y), 0).rgb;
    float3 c3 = srv1.SampleLevel(lin_clamp, uv + float2( texel.x,  texel.y), 0).rgb;
    float3 c_avg = 0.25 * (c0 + c1 + c2 + c3);

    float yp = luma_of(p_avg);
    float yc = luma_of(c_avg);
    float edge_p = abs(luma_of(p1) - luma_of(p0)) + abs(luma_of(p2) - luma_of(p0));
    float edge_c = abs(luma_of(c1) - luma_of(c0)) + abs(luma_of(c2) - luma_of(c0));
    float diff = max(max(abs(c_avg.r - p_avg.r), abs(c_avg.g - p_avg.g)), abs(c_avg.b - p_avg.b));
    float ui_static = (diff < 0.012 && edge_c > 0.12) ? 1.0 : 0.0;

    uav0[id.xy] = float4(yp, edge_p, 0.0, 1.0);
    uav1[id.xy] = float4(yc, edge_c, ui_static, 1.0);
}

float patch_sad(int2 base_q, int2 offset_q, int2 q_max) {
    float sad = 0.0;
    [unroll]
    for (int dy = -1; dy <= 2; ++dy) {
        [unroll]
        for (int dx = -1; dx <= 2; ++dx) {
            int2 p_pos = clamp(base_q + int2(dx, dy), int2(0, 0), q_max);
            int2 c_pos = clamp(base_q + int2(dx, dy) + offset_q, int2(0, 0), q_max);
            float2 lp = srv0.Load(int3(p_pos, 0)).xy;
            float2 lc = srv1.Load(int3(c_pos, 0)).xy;
            sad += abs(lc.x - lp.x) + 0.5 * abs(lc.y - lp.y);
        }
    }
    return sad * (1.0 / 16.0);
}

// Pass 2: Coarse-to-fine block-matching optical flow on quarter-res luma+gradient pyramid.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void cs_optical_flow(uint3 id : SV_DispatchThreadID) {
    if (id.x >= mv_size.x || id.y >= mv_size.y) return;
    int2 q_max = int2(quarter_size) - int2(1, 1);
    int2 base_q = int2(id.xy) * 2;

    // Evaluate zero-motion first with slight stability preference to prevent background shimmer.
    int2 best_off = int2(0, 0);
    float zero_sad = patch_sad(base_q, int2(0, 0), q_max);
    float best_sad = zero_sad * 0.92;

    // Coarse search: step 2 over [-4, +4] quarter-res pixels (+-16 px at 720p, 2.25x faster on Polaris).
    [unroll]
    for (int cy = -4; cy <= 4; cy += 2) {
        [unroll]
        for (int cx = -4; cx <= 4; cx += 2) {
            if (cx == 0 && cy == 0) continue;
            float s = patch_sad(base_q, int2(cx, cy), q_max);
            if (s < best_sad) {
                best_sad = s;
                best_off = int2(cx, cy);
            }
        }
    }

    // Fine 1-pixel quarter-res refinement (+-4 px full-res) around best coarse match.
    int2 center = best_off;
    [unroll]
    for (int fy = -1; fy <= 1; ++fy) {
        [unroll]
        for (int fx = -1; fx <= 1; ++fx) {
            if (fx == 0 && fy == 0) continue;
            int2 cand = center + int2(fx, fy);
            float s = patch_sad(base_q, cand, q_max);
            if (s < best_sad) {
                best_sad = s;
                best_off = cand;
            }
        }
    }

    // Sub-block parabolic refinement in UV space.
    float sx_m = patch_sad(base_q, best_off + int2(-1, 0), q_max);
    float sx_p = patch_sad(base_q, best_off + int2( 1, 0), q_max);
    float sy_m = patch_sad(base_q, best_off + int2(0, -1), q_max);
    float sy_p = patch_sad(base_q, best_off + int2(0,  1), q_max);
    float denom_x = max(2.0 * (sx_m + sx_p - 2.0 * best_sad), 1e-4);
    float denom_y = max(2.0 * (sy_m + sy_p - 2.0 * best_sad), 1e-4);
    float2 sub = clamp(float2(sx_m - sx_p, sy_m - sy_p) / float2(denom_x, denom_y), -0.45, 0.45);

    float2 mv_uv = (float2(best_off) + sub) / float2(quarter_size);
    float conf = saturate(1.0 - (best_sad - 0.015) / 0.16);
    float ui_flag = srv1.Load(int3(clamp(base_q, int2(0, 0), q_max), 0)).z;
    uav0[id.xy] = float4(mv_uv, conf, ui_flag);
}

float3 apply_cas_3x3(Texture2D<float4> tex, float2 uv, float2 texel, float3 center, float amount) {
    if (amount <= 0.001) return center;
    float3 n = tex.SampleLevel(lin_clamp, uv + float2(0.0, -texel.y), 0).rgb;
    float3 s = tex.SampleLevel(lin_clamp, uv + float2(0.0,  texel.y), 0).rgb;
    float3 w = tex.SampleLevel(lin_clamp, uv + float2(-texel.x, 0.0), 0).rgb;
    float3 e = tex.SampleLevel(lin_clamp, uv + float2( texel.x, 0.0), 0).rgb;
    float3 mn = min(min(min(n, s), min(w, e)), center);
    float3 mx = max(max(max(n, s), max(w, e)), center);
    float3 amp = sqrt(saturate(min(mn, 1.0 - mx) / max(mx, 1e-4)));
    float3 weight = -amp * lerp(0.0, 0.20, amount);
    float3 rcp_w = rcp(1.0 + 4.0 * weight);
    return saturate((center + (n + s + w + e) * weight) * rcp_w);
}

// Pass 3a: Standalone spatial CAS pass on real rendered frame.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void cs_cas_only(uint3 id : SV_DispatchThreadID) {
    if (id.x >= full_size.x || id.y >= full_size.y) return;
    float2 texel = 1.0 / float2(full_size);
    float2 uv = (float2(id.xy) + 0.5) * texel;
    float3 c = srv1.Load(int3(id.xy, 0)).rgb;
    float3 out_c = apply_cas_3x3(srv1, uv, texel, c, cas_amount);
    uav0[id.xy] = float4(out_c, 1.0);
}

// Pass 3b: Bidirectional motion-compensated frame synthesis + HUD protection + fused CAS.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void cs_synthesize(uint3 id : SV_DispatchThreadID) {
    if (id.x >= full_size.x || id.y >= full_size.y) return;
    float2 texel = 1.0 / float2(full_size);
    float2 uv = (float2(id.xy) + 0.5) * texel;

    float3 c_prev = srv0.Load(int3(id.xy, 0)).rgb;
    float3 c_curr = srv1.Load(int3(id.xy, 0)).rgb;

    // 5-tap filtered motion vector & confidence from bilinear MV field.
    float2 mv_texel = 1.0 / float2(mv_size);
    float4 m0 = srv2.SampleLevel(lin_clamp, uv, 0);
    float4 m1 = srv2.SampleLevel(lin_clamp, uv + float2( mv_texel.x, 0.0), 0);
    float4 m2 = srv2.SampleLevel(lin_clamp, uv + float2(-mv_texel.x, 0.0), 0);
    float4 m3 = srv2.SampleLevel(lin_clamp, uv + float2(0.0,  mv_texel.y), 0);
    float4 m4 = srv2.SampleLevel(lin_clamp, uv + float2(0.0, -mv_texel.y), 0);
    float4 m_avg = 0.4 * m0 + 0.15 * (m1 + m2 + m3 + m4);

    float2 mv = m_avg.xy;
    float conf = m_avg.z;
    float ui_static = m_avg.w;

    // Crisp HUD / subtitle / crosshair pin: static high-contrast pixels stay razor sharp.
    float px_diff = max(max(abs(c_curr.r - c_prev.r), abs(c_curr.g - c_prev.g)), abs(c_curr.b - c_prev.b));
    if (px_diff < 0.008 || ui_static > 0.65) {
        float3 sharp_hud = apply_cas_3x3(srv1, uv, texel, c_curr, cas_amount);
        uav0[id.xy] = float4(sharp_hud, 1.0);
        return;
    }

    // Hard scene-cut fallback: avoid ghosting across unrelated camera cuts.
    if (conf < 0.08) {
        float3 cut_c = apply_cas_3x3(srv1, uv, texel, c_curr, cas_amount);
        uav0[id.xy] = float4(cut_c, 1.0);
        return;
    }

    // Bidirectional motion-compensated warp at sub-frame phase `alpha` in (0, 1).
    float2 uv_prev = clamp(uv - alpha * mv, texel * 0.5, 1.0 - texel * 0.5);
    float2 uv_curr = clamp(uv + (1.0 - alpha) * mv, texel * 0.5, 1.0 - texel * 0.5);
    float3 w_prev = srv0.SampleLevel(lin_clamp, uv_prev, 0).rgb;
    float3 w_curr = srv1.SampleLevel(lin_clamp, uv_curr, 0).rgb;

    float warp_err = abs(luma_of(w_curr) - luma_of(w_prev));
    float agree = saturate(1.0 - warp_err * 3.0) * conf;
    float3 warped = lerp(w_prev, w_curr, alpha);
    float3 linear_blend = lerp(c_prev, c_curr, alpha);
    float3 synth = lerp(linear_blend, warped, agree);

    if (cas_amount > 0.001) {
        // Lightweight local unsharp boost proportional to CAS on synthesized interior pixels.
        float3 base_sharp = apply_cas_3x3(srv1, uv_curr, texel, w_curr, cas_amount);
        synth = saturate(synth + (base_sharp - w_curr) * (alpha * agree));
    }
    uav0[id.xy] = float4(synth, 1.0);
}
"#;

struct Pipelines {
    root: ID3D12RootSignature,
    luma: ID3D12PipelineState,
    flow: ID3D12PipelineState,
    cas_only: ID3D12PipelineState,
    synth: ID3D12PipelineState,
}

fn compile_entry(entry: &windows::core::PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errs: Option<ID3DBlob> = None;
    // SAFETY: static HLSL source and valid output pointers.
    let res = unsafe {
        D3DCompile(
            HLSL_SHADERS.as_ptr().cast(),
            HLSL_SHADERS.len(),
            s!("polaris_fg.hlsl"),
            None,
            None,
            *entry,
            s!("cs_5_0"),
            0,
            0,
            &mut code,
            Some(&mut errs),
        )
    };
    if let Err(e) = res {
        if let Some(err_blob) = errs {
            // SAFETY: valid error message buffer from D3DCompile.
            let msg = unsafe {
                std::slice::from_raw_parts(
                    err_blob.GetBufferPointer().cast::<u8>(),
                    err_blob.GetBufferSize(),
                )
            };
            tracing::warn!(
                error = %String::from_utf8_lossy(msg),
                "Polaris FG shader compile error"
            );
        }
        return Err(e);
    }
    code.ok_or_else(windows::core::Error::empty)
}

impl Pipelines {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let b_luma = compile_entry(&s!("cs_luma_pyramid"))?;
        let b_flow = compile_entry(&s!("cs_optical_flow"))?;
        let b_cas = compile_entry(&s!("cs_cas_only"))?;
        let b_synth = compile_entry(&s!("cs_synthesize"))?;
        // SAFETY: embedded root signature in `b_luma` matches all four shaders.
        unsafe {
            let luma_bytes = std::slice::from_raw_parts(
                b_luma.GetBufferPointer().cast::<u8>(),
                b_luma.GetBufferSize(),
            );
            let root: ID3D12RootSignature = device.CreateRootSignature(0, luma_bytes)?;
            let make_pso = |blob: &ID3DBlob| -> windows::core::Result<ID3D12PipelineState> {
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: blob.GetBufferPointer(),
                        BytecodeLength: blob.GetBufferSize(),
                    },
                    ..Default::default()
                })
            };
            Ok(Self {
                luma: make_pso(&b_luma)?,
                flow: make_pso(&b_flow)?,
                cas_only: make_pso(&b_cas)?,
                synth: make_pso(&b_synth)?,
                root,
            })
        }
    }
}

struct Targets {
    width: u32,
    height: u32,
    quarter_size: [u32; 2],
    mv_size: [u32; 2],
    format: DXGI_FORMAT,
    hist: [ID3D12Resource; 2],
    luma: [ID3D12Resource; 2],
    mv: ID3D12Resource,
    synth: ID3D12Resource,
    heap: ID3D12DescriptorHeap,
    step: usize,
    curr_slot: usize,
    primed: bool,
}

fn make_tex2d(
    device: &ID3D12Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    uav: bool,
    initial: D3D12_RESOURCE_STATES,
) -> windows::core::Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width.max(1)),
        Height: height.max(1),
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: if uav {
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        } else {
            D3D12_RESOURCE_FLAG_NONE
        },
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: valid texture creation on device-local default heap.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, initial, None, &mut out)?;
    }
    out.ok_or_else(windows::core::Error::empty)
}

impl Targets {
    fn new(
        device: &ID3D12Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Self> {
        let qx = (width / 4).max(1);
        let qy = (height / 4).max(1);
        let mx = (qx / 2).max(1);
        let my = (qy / 2).max(1);

        let hist0 = make_tex2d(device, width, height, format, false, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
        let hist1 = make_tex2d(device, width, height, format, false, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)?;
        let luma0 = make_tex2d(device, qx, qy, DXGI_FORMAT_R16G16B16A16_FLOAT, true, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        let luma1 = make_tex2d(device, qx, qy, DXGI_FORMAT_R16G16B16A16_FLOAT, true, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        let mv = make_tex2d(device, mx, my, DXGI_FORMAT_R16G16B16A16_FLOAT, true, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        let synth = make_tex2d(device, width, height, format, true, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;

        // Descriptor layout (24 slots):
        // [0..4]:  Order A (prev=hist0, curr=hist1, mv, unused) SRVs
        // [4..8]:  Order B (prev=hist1, curr=hist0, mv, unused) SRVs
        // [8..12]: Luma SRVs (luma0, luma1, luma0, luma1)
        // [12..14]: Luma UAVs (luma0, luma1)
        // [14..16]: MV UAV (mv, luma1 dummy unused)
        // [16..18]: Synth UAV (synth, luma1 dummy unused)
        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 20,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?
        };
        let step = unsafe {
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize
        };
        let cpu0 = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let at = |slot: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: cpu0.ptr + slot * step,
        };

        let make_srv = |res: &ID3D12Resource, fmt: DXGI_FORMAT, slot: usize| {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: fmt,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            // SAFETY: valid descriptor slot and texture.
            unsafe { device.CreateShaderResourceView(res, Some(&desc), at(slot)) };
        };
        let make_uav = |res: &ID3D12Resource, fmt: DXGI_FORMAT, slot: usize| {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: fmt,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV {
                        MipSlice: 0,
                        PlaneSlice: 0,
                    },
                },
            };
            // SAFETY: valid descriptor slot and UAV texture.
            unsafe { device.CreateUnorderedAccessView(res, None, Some(&desc), at(slot)) };
        };

        // Order A: prev = hist0, curr = hist1
        make_srv(&hist0, format, 0);
        make_srv(&hist1, format, 1);
        make_srv(&mv, DXGI_FORMAT_R16G16B16A16_FLOAT, 2);
        make_srv(&hist1, format, 3);

        // Order B: prev = hist1, curr = hist0
        make_srv(&hist1, format, 4);
        make_srv(&hist0, format, 5);
        make_srv(&mv, DXGI_FORMAT_R16G16B16A16_FLOAT, 6);
        make_srv(&hist0, format, 7);

        // Luma pyramid SRVs
        make_srv(&luma0, DXGI_FORMAT_R16G16B16A16_FLOAT, 8);
        make_srv(&luma1, DXGI_FORMAT_R16G16B16A16_FLOAT, 9);
        make_srv(&luma0, DXGI_FORMAT_R16G16B16A16_FLOAT, 10);
        make_srv(&luma1, DXGI_FORMAT_R16G16B16A16_FLOAT, 11);

        // UAV pairs
        make_uav(&luma0, DXGI_FORMAT_R16G16B16A16_FLOAT, 12);
        make_uav(&luma1, DXGI_FORMAT_R16G16B16A16_FLOAT, 13);

        make_uav(&mv, DXGI_FORMAT_R16G16B16A16_FLOAT, 14);
        make_uav(&synth, format, 15);

        make_uav(&synth, format, 16);
        make_uav(&luma1, DXGI_FORMAT_R16G16B16A16_FLOAT, 17);

        Ok(Self {
            width,
            height,
            quarter_size: [qx, qy],
            mv_size: [mx, my],
            format,
            hist: [hist0, hist1],
            luma: [luma0, luma1],
            mv,
            synth,
            heap,
            step,
            curr_slot: 1,
            primed: false,
        })
    }

    fn gpu_at(&self, slot: usize) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        // SAFETY: shader-visible heap.
        let base = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart() };
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: base.ptr + (slot * self.step) as u64,
        }
    }
}

struct HighResTimer(Option<HANDLE>);

// SAFETY: kernel waitable timer handle is thread-safe.
unsafe impl Send for HighResTimer {}

impl HighResTimer {
    fn new() -> Self {
        // SAFETY: standard Win32 high-resolution waitable timer creation.
        let h = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
        };
        Self(h)
    }

    fn sleep_us(&self, us: u64) {
        if us < 250 {
            return;
        }
        if let Some(h) = self.0 {
            let due_100ns: i64 = -((us.min(50_000) * 10) as i64);
            // SAFETY: relative negative 100ns wait interval on owned timer handle.
            unsafe {
                if SetWaitableTimer(h, &due_100ns, 0, None, None, false).is_ok() {
                    let _ = WaitForSingleObject(h, 60);
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_micros(us.min(50_000)));
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            // SAFETY: owned Win32 handle.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

pub(crate) struct PolarisPresenter {
    pipelines: Option<Pipelines>,
    init_tried: bool,
    targets: Option<Targets>,
    work_ring: Vec<(HostList, u64)>,
    timer: HighResTimer,
    last_present: Option<Instant>,
    ema_dt_ms: f64,
    last_snap: Option<Instant>,
}

impl PolarisPresenter {
    pub(crate) fn new() -> Self {
        Self {
            pipelines: None,
            init_tried: false,
            targets: None,
            work_ring: Vec::new(),
            timer: HighResTimer::new(),
            last_present: None,
            ema_dt_ms: 50.0,
            last_snap: None,
        }
    }

    fn take_work_slot(&mut self, host: &Host) -> Option<usize> {
        let finished = Host::finished_flight();
        if let Some(i) = self.work_ring.iter().position(|(_, flown)| *flown <= finished) {
            return Some(i);
        }
        if self.work_ring.len() < 8
            && let Ok(list) = host.new_list()
        {
            list.close();
            self.work_ring.push((list, 0));
            return Some(self.work_ring.len() - 1);
        }
        None
    }

    pub(crate) fn resize(&mut self) {
        self.targets = None;
    }

    fn active_multiplier(&mut self) -> u32 {
        let now = Instant::now();
        if let Some(prev) = self.last_present.replace(now) {
            let dt_ms = now.duration_since(prev).as_secs_f64() * 1000.0;
            if (1.0..=2000.0).contains(&dt_ms) {
                self.ema_dt_ms = self.ema_dt_ms * 0.78 + dt_ms * 0.22;
            }
        }
        let mode = FgMode::from_env();
        if mode == FgMode::Off {
            POLARIS_FG_MULTIPLIER.store(1, Ordering::Relaxed);
            return 1;
        }
        // Auto-disable FG only during loading stalls / freezes (< VICTORY_POLARIS_FG_MIN_FPS).
        let base_fps = 1000.0 / self.ema_dt_ms.max(1.0);
        if base_fps < fg_min_fps() {
            POLARIS_FG_MULTIPLIER.store(1, Ordering::Relaxed);
            return 1;
        }
        let mult = match mode {
            FgMode::Off => 1,
            FgMode::Fixed(n) => n.clamp(2, 4),
            FgMode::Adaptive => {
                if base_fps >= 31.5 {
                    1
                } else if base_fps >= 15.5 {
                    2
                } else if base_fps >= 10.5 {
                    3
                } else {
                    4
                }
            }
        };
        POLARIS_FG_MULTIPLIER.store(mult, Ordering::Relaxed);
        mult
    }

    fn ensure_ready(
        &mut self,
        host: &Host,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> bool {
        if !self.init_tried {
            self.init_tried = true;
            match Pipelines::new(&host.device) {
                Ok(p) => {
                    tracing::info!(
                        fg_mode = ?FgMode::from_env(),
                        fg_min_fps = fg_min_fps(),
                        cas = cas_strength(),
                        "Polaris Compute Frame Generation & CAS pipelines ready"
                    );
                    self.pipelines = Some(p);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Polaris Compute FG/CAS unavailable");
                }
            }
        }
        if self.pipelines.is_none() {
            return false;
        }
        let need_targets = self
            .targets
            .as_ref()
            .is_none_or(|t| (t.width, t.height, t.format) != (width, height, format));
        if need_targets {
            self.targets = Targets::new(&host.device, width, height, format)
                .map_err(|e| {
                    tracing::warn!(error = %e, width, height, format = format.0, "Polaris FG targets refused");
                })
                .ok();
        }
        self.targets.is_some()
    }

    pub(crate) fn maybe_save_snapshot(&mut self, host: &Host, back: &ID3D12Resource, frame: u64) {
        let Some(dir) = snap_dir() else { return };
        let due = self.last_snap.is_none_or(|t| t.elapsed() >= snap_every());
        if !due {
            return;
        }
        self.last_snap = Some(Instant::now());
        let Ok(snap_list) = host.new_list() else { return };
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut total = 0u64;
        // SAFETY: live swapchain buffer in PRESENT state.
        let readback = unsafe {
            let desc = back.GetDesc();
            host.device.GetCopyableFootprints(
                &desc,
                0,
                1,
                0,
                Some(&mut footprint),
                None,
                None,
                Some(&mut total),
            );
            let mut rb: Option<ID3D12Resource> = None;
            let ok = host
                .device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_READBACK,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: total.max(256),
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut rb,
                )
                .is_ok();
            if !ok {
                snap_list.close();
                return;
            }
            let rb = rb.unwrap();
            snap_list.list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&rb),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: footprint,
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            snap_list.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            snap_list.list.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
            rb
        };
        snap_list.close();
        host.execute(&[&snap_list]);

        let f = footprint.Footprint;
        let bgra = matches!(
            f.Format,
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        );
        if !bgra
            && !matches!(
                f.Format,
                DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
            )
        {
            return;
        }
        let mut ptr = std::ptr::null_mut();
        // SAFETY: synchronous `host.execute` completed the copy into `readback`.
        let raw_copy = unsafe {
            if readback.Map(0, None, Some(&mut ptr)).is_err() {
                return;
            }
            let len = f.RowPitch as usize * f.Height as usize;
            let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
            readback.Unmap(0, None);
            bytes
        };
        let folder = dir.clone();
        let (width, height, pitch) = (f.Width, f.Height, f.RowPitch as usize);
        let _ = std::thread::Builder::new()
            .name("polaris-snap".into())
            .spawn(move || {
                let _ = std::fs::create_dir_all(&folder);
                let png = encode_png_full(width, height, pitch, bgra, &raw_copy);
                let out = folder.join(format!("polaris-frame-{frame}.png"));
                let _ = std::fs::write(out, png);
            });
    }

    /// Runs Polaris CAS and/or Native Compute Frame Generation.
    /// Supports both single-plane (Series X) and two-plane (Series S scene + UI overlay)
    /// presentation: optical flow and CAS always run strictly on the clean HUD-free `scene_src`,
    /// then the optional UI overlay plane is composited cleanly onto every presented frame.
    /// Returns `true` if this method handled all swapchain `Present` calls for this rendered frame.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn present_with_polaris<F>(
        &mut self,
        host: &Host,
        swap_chain: &IDXGISwapChain3,
        present_flags: DXGI_PRESENT,
        scene_src: &ID3D12Resource,
        scene_state: D3D12_RESOURCE_STATES,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        mut overlay: Option<(
            &ID3D12Resource,
            D3D12_RESOURCE_STATES,
            DXGI_FORMAT,
            &mut crate::compose::Composer,
        )>,
        mut draw_overlays: F,
    ) -> bool
    where
        F: FnMut(&HostList, &ID3D12Resource),
    {
        let cas = cas_strength();
        let mult = self.active_multiplier();
        if mult <= 1 && cas <= 0.001 && FgMode::from_env() == FgMode::Off {
            return false;
        }
        if !self.ensure_ready(host, width, height, format) {
            return false;
        }

        // Helper: writes `src` (in `src_state`) into `back` (in `PRESENT`), compositing the
        // optional Series S UI overlay plane if present, leaving `back` in `COPY_DEST` and
        // restoring `src` to `src_state`.
        let blit_or_compose = |work: &HostList,
                               compose_slot: usize,
                               src: &ID3D12Resource,
                               src_state: D3D12_RESOURCE_STATES,
                               back: &ID3D12Resource,
                               overlay: &mut Option<(
            &ID3D12Resource,
            D3D12_RESOURCE_STATES,
            DXGI_FORMAT,
            &mut crate::compose::Composer,
        )>|
         -> bool {
            let l = &work.list;
            // SAFETY: open command list and live D3D12 resources.
            unsafe {
                if let Some((over, over_state, over_fmt, composer)) = overlay.as_mut() {
                    work.keep(*over);
                    let mut pre = Vec::with_capacity(3);
                    if src_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(
                            src,
                            src_state,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        ));
                    }
                    if *over_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        pre.push(transition(
                            over,
                            *over_state,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        ));
                    }
                    pre.push(transition(
                        back,
                        D3D12_RESOURCE_STATE_PRESENT,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    ));
                    l.ResourceBarrier(&pre);
                    if let Err(err) = composer.record(
                        host,
                        compose_slot,
                        l,
                        [(src, format), (*over, *over_fmt)],
                        back,
                        (width, height),
                    ) {
                        tracing::warn!(%err, "Polaris two-plane compose failed; falling back");
                        return false;
                    }
                    let mut post = Vec::with_capacity(3);
                    if src_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(
                            src,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            src_state,
                        ));
                    }
                    if *over_state != D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE {
                        post.push(transition(
                            over,
                            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                            *over_state,
                        ));
                    }
                    post.push(transition(
                        back,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ));
                    l.ResourceBarrier(&post);
                } else {
                    l.ResourceBarrier(&[
                        transition(src, src_state, D3D12_RESOURCE_STATE_COPY_SOURCE),
                        transition(
                            back,
                            D3D12_RESOURCE_STATE_PRESENT,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        ),
                    ]);
                    l.CopyResource(back, src);
                    l.ResourceBarrier(&[transition(
                        src,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        src_state,
                    )]);
                }
            }
            true
        };

        let started = Instant::now();
        let Some(slot_idx) = self.take_work_slot(host) else {
            return false;
        };
        let p = self.pipelines.as_ref().unwrap();
        let t = self.targets.as_mut().unwrap();

        // Advance ping-pong history slot and copy clean HUD-free / overlay-free scene into `hist[curr]`.
        t.curr_slot ^= 1;
        let curr_slot = t.curr_slot;
        let srv_base = if curr_slot == 1 { 0 } else { 4 }; // Order A (prev=0,curr=1) vs Order B (prev=1,curr=0)
        let constants_base = [
            width,
            height,
            t.quarter_size[0],
            t.quarter_size[1],
            t.mv_size[0],
            t.mv_size[1],
            0.5f32.to_bits(),
            cas.to_bits(),
        ];

        let can_interpolate = mult >= 2 && t.primed;
        t.primed = true;

        if !can_interpolate {
            // Either mult == 1 (CAS-only or FG warming first frame): copy into hist[curr], optionally CAS, draw overlays, Present once.
            let work = &self.work_ring[slot_idx].0;
            work.reset();
            work.keep(scene_src);
            // SAFETY: valid open list and resources.
            let ok = unsafe {
                let index = swap_chain.GetCurrentBackBufferIndex();
                let Ok(back) = swap_chain.GetBuffer::<ID3D12Resource>(index) else {
                    work.close();
                    return false;
                };
                let l = &work.list;
                let mut pre = Vec::with_capacity(3);
                if scene_state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                    pre.push(transition(
                        scene_src,
                        scene_state,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    ));
                }
                pre.push(transition(
                    &t.hist[curr_slot],
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ));
                l.ResourceBarrier(&pre);
                l.CopyResource(&t.hist[curr_slot], scene_src);
                if scene_state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                    l.ResourceBarrier(&[transition(
                        scene_src,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        scene_state,
                    )]);
                }
                l.ResourceBarrier(&[transition(
                    &t.hist[curr_slot],
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                )]);

                let (out_tex, out_state) = if cas > 0.001 {
                    l.SetDescriptorHeaps(&[Some(t.heap.clone())]);
                    l.SetComputeRootSignature(&p.root);
                    l.SetPipelineState(&p.cas_only);
                    l.SetComputeRoot32BitConstants(0, 8, constants_base.as_ptr().cast(), 0);
                    l.SetComputeRootDescriptorTable(1, t.gpu_at(srv_base));
                    l.SetComputeRootDescriptorTable(2, t.gpu_at(16));
                    l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
                    (&t.synth, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)
                } else {
                    (
                        &t.hist[curr_slot],
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    )
                };
                if !blit_or_compose(work, 16 + slot_idx, out_tex, out_state, &back, &mut overlay) {
                    work.close();
                    return false;
                }
                draw_overlays(work, &back);
                l.ResourceBarrier(&[transition(
                    &back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
                true
            };
            if !ok {
                return false;
            }
            work.close();
            let flown = host.execute_own(&self.work_ring[slot_idx].0);
            self.work_ring[slot_idx].1 = flown;
            // SAFETY: swapchain present.
            unsafe {
                let _ = swap_chain.Present(0, present_flags);
            }
            return true;
        }

        // Full Optical-Flow Frame Generation path (`mult` in 2..=4):
        // Cap sub-step pacing to 16 ms (1 VSync) so FG never stalls the game's next frame.
        let sub_interval_us = ((self.ema_dt_ms * 1000.0) / f64::from(mult)).clamp(2_000.0, 16_000.0) as u64;
        let mut pure_fg_us = 0u64;

        // Step 1: Copy `scene_src` -> `hist[curr]`, run Luma Pyramid + Optical Flow, and synthesize sub-frame 1 (`alpha = 1 / mult`).
        for step_idx in 1..=mult {
            let step_t0 = Instant::now();
            let step_slot = if step_idx == 1 {
                slot_idx
            } else {
                match self.take_work_slot(host) {
                    Some(s) => s,
                    None => {
                        // All async slots busy; settle in-flight work and reuse slot 0.
                        host.execute(&[]);
                        0
                    }
                }
            };
            let p = self.pipelines.as_ref().unwrap();
            let t = self.targets.as_mut().unwrap();
            let work = &self.work_ring[step_slot].0;
            work.reset();
            if step_idx == 1 {
                work.keep(scene_src);
            }
            // SAFETY: open command list, valid swapchain buffer for this Present rotation, valid descriptors.
            let ok = unsafe {
                let index = swap_chain.GetCurrentBackBufferIndex();
                let Ok(back) = swap_chain.GetBuffer::<ID3D12Resource>(index) else {
                    work.close();
                    return false;
                };
                let l = &work.list;

                if step_idx == 1 {
                    let mut pre = Vec::with_capacity(2);
                    if scene_state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                        pre.push(transition(
                            scene_src,
                            scene_state,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        ));
                    }
                    pre.push(transition(
                        &t.hist[curr_slot],
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ));
                    l.ResourceBarrier(&pre);
                    l.CopyResource(&t.hist[curr_slot], scene_src);
                    if scene_state != D3D12_RESOURCE_STATE_COPY_SOURCE {
                        l.ResourceBarrier(&[transition(
                            scene_src,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                            scene_state,
                        )]);
                    }
                    l.ResourceBarrier(&[transition(
                        &t.hist[curr_slot],
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    )]);

                    // Pass 1: Quarter-res luma + gradient + static-HUD pyramid
                    l.SetDescriptorHeaps(&[Some(t.heap.clone())]);
                    l.SetComputeRootSignature(&p.root);
                    l.SetPipelineState(&p.luma);
                    l.SetComputeRoot32BitConstants(0, 8, constants_base.as_ptr().cast(), 0);
                    l.SetComputeRootDescriptorTable(1, t.gpu_at(srv_base));
                    l.SetComputeRootDescriptorTable(2, t.gpu_at(12));
                    l.Dispatch(t.quarter_size[0].div_ceil(8), t.quarter_size[1].div_ceil(8), 1);

                    l.ResourceBarrier(&[
                        transition(
                            &t.luma[0],
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        ),
                        transition(
                            &t.luma[1],
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        ),
                    ]);

                    // Pass 2: Hierarchical block-matching optical flow
                    l.SetPipelineState(&p.flow);
                    l.SetComputeRootDescriptorTable(1, t.gpu_at(8));
                    l.SetComputeRootDescriptorTable(2, t.gpu_at(14));
                    l.Dispatch(t.mv_size[0].div_ceil(8), t.mv_size[1].div_ceil(8), 1);

                    l.ResourceBarrier(&[
                        transition(
                            &t.mv,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        ),
                        transition(
                            &t.luma[0],
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        ),
                        transition(
                            &t.luma[1],
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        ),
                    ]);
                } else {
                    l.SetDescriptorHeaps(&[Some(t.heap.clone())]);
                    l.SetComputeRootSignature(&p.root);
                }

                if step_idx < mult {
                    // Synthesized intermediate frame `alpha = step_idx / mult`
                    let alpha = step_idx as f32 / mult as f32;
                    let mut c = constants_base;
                    c[6] = alpha.to_bits();
                    l.SetPipelineState(&p.synth);
                    l.SetComputeRoot32BitConstants(0, 8, c.as_ptr().cast(), 0);
                    l.SetComputeRootDescriptorTable(1, t.gpu_at(srv_base));
                    l.SetComputeRootDescriptorTable(2, t.gpu_at(16));
                    l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);

                    if !blit_or_compose(
                        work,
                        16 + step_slot,
                        &t.synth,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        &back,
                        &mut overlay,
                    ) {
                        work.close();
                        return false;
                    }
                } else {
                    // Final real rendered frame (`alpha = 1.0`), with optional CAS sharpening + restore `mv` to UAV
                    let (out_tex, out_state) = if cas > 0.001 {
                        l.SetPipelineState(&p.cas_only);
                        l.SetComputeRoot32BitConstants(0, 8, constants_base.as_ptr().cast(), 0);
                        l.SetComputeRootDescriptorTable(1, t.gpu_at(srv_base));
                        l.SetComputeRootDescriptorTable(2, t.gpu_at(16));
                        l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
                        (&t.synth, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)
                    } else {
                        (
                            &t.hist[curr_slot],
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        )
                    };
                    if !blit_or_compose(work, 16 + step_slot, out_tex, out_state, &back, &mut overlay) {
                        work.close();
                        return false;
                    }
                    l.ResourceBarrier(&[transition(
                        &t.mv,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    )]);
                }

                draw_overlays(work, &back);
                l.ResourceBarrier(&[transition(
                    &back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
                true
            };
            if !ok {
                return false;
            }
            work.close();
            let flown = host.execute_own(&self.work_ring[step_slot].0);
            self.work_ring[step_slot].1 = flown;
            if step_idx < mult {
                pure_fg_us += step_t0.elapsed().as_micros() as u64;
            }
            // SAFETY: present sub-frame or final frame.
            unsafe {
                let _ = swap_chain.Present(0, present_flags);
            }
            if step_idx < mult {
                POLARIS_GENERATED_FRAMES.fetch_add(1, Ordering::Relaxed);
                // Pace evenly across the rendered frame interval so sub-frames never bunch together.
                let target_elapsed_us = sub_interval_us.saturating_mul(u64::from(step_idx));
                let spent_us = started.elapsed().as_micros() as u64;
                if target_elapsed_us > spent_us {
                    self.timer.sleep_us(target_elapsed_us - spent_us);
                }
            }
        }
        POLARIS_FG_US.fetch_add(pure_fg_us, Ordering::Relaxed);
        true
    }
}

fn encode_png_full(width: u32, height: u32, pitch: usize, bgra: bool, rows: &[u8]) -> Vec<u8> {
    let (w, h) = (width.max(1), height.max(1));
    let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0);
        let row = &rows[y * pitch..];
        for x in 0..w as usize {
            let p = &row[x * 4..x * 4 + 3];
            if bgra {
                raw.extend_from_slice(&[p[2], p[1], p[0]]);
            } else {
                raw.extend_from_slice(p);
            }
        }
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    let mut comp = vec![0u8; zlib_rs::compress_bound(raw.len())];
    let (idat, _) = zlib_rs::compress_slice(&mut comp, &raw, zlib_rs::DeflateConfig::new(3));
    write_png_chunk(&mut png, b"IDAT", idat);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend_from_slice(kind);
    png.extend_from_slice(data);
    let mut crc = !0u32;
    for &b in &png[start..] {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    png.extend_from_slice(&(!crc).to_be_bytes());
}
