//! Hardware & D3D12 capability probe for AMD Polaris (RX 580 / GCN4) and Zen CPUs.

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;

pub fn run() {
    println!("=== VICTORY POLARIS HARDWARE & D3D12 CAPABILITY PROBE ===");
    // 1. CPU & SIMD capabilities
    let logical_cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!(
        "CPU: logical_cores={logical_cores} avx2={} fma={} bmi1={} bmi2={} f16c={} lzcnt={} popcnt={}",
        std::arch::is_x86_feature_detected!("avx2"),
        std::arch::is_x86_feature_detected!("fma"),
        std::arch::is_x86_feature_detected!("bmi1"),
        std::arch::is_x86_feature_detected!("bmi2"),
        std::arch::is_x86_feature_detected!("f16c"),
        std::arch::is_x86_feature_detected!("lzcnt"),
        std::arch::is_x86_feature_detected!("popcnt"),
    );

    // 2. System RAM & Pagefile
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            println!(
                "Memory: phys_total_mb={} phys_avail_mb={} commit_limit_mb={} commit_avail_mb={}",
                m.ullTotalPhys >> 20,
                m.ullAvailPhys >> 20,
                m.ullTotalPageFile >> 20,
                m.ullAvailPageFile >> 20,
            );
        }
    }

    // 3. Enumerate all DXGI adapters
    unsafe {
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            for idx in 0.. {
                let Ok(a) = factory.EnumAdapters1(idx) else {
                    break;
                };
                if let Ok(d) = a.GetDesc1() {
                    let len = d
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(d.Description.len());
                    let name = String::from_utf16_lossy(&d.Description[..len]);
                    println!(
                        "DXGI Adapter #{idx}: '{}' vendor={:#06x} device={:#06x} dedicated_vram_mb={} shared_sys_mb={} flags={:#x}",
                        name,
                        d.VendorId,
                        d.DeviceId,
                        d.DedicatedVideoMemory >> 20,
                        d.SharedSystemMemory >> 20,
                        d.Flags
                    );
                }
            }
        }
    }

    // 4. Selected hardware adapter & D3D12 feature probe
    let Some((adapter, name, vram)) = victory_shader::emit::host::hardware_adapter() else {
        println!("ERROR: No hardware adapter found!");
        return;
    };
    println!(
        "Selected Adapter: '{}' (Dedicated VRAM: {} MiB)",
        name,
        vram >> 20
    );

    unsafe {
        let mut device: Option<ID3D12Device> = None;
        if let Err(e) = D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) {
            println!("ERROR: D3D12CreateDevice failed: {e}");
            return;
        }
        let dev = device.unwrap();

        let mut o0 = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        let _ = dev.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut o0).cast(),
            size_of_val(&o0) as u32,
        );
        let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        let _ = dev.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS1,
            (&raw mut o1).cast(),
            size_of_val(&o1) as u32,
        );
        let mut o2 = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
        let _ = dev.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS2,
            (&raw mut o2).cast(),
            size_of_val(&o2) as u32,
        );
        let mut o3 = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
        let _ = dev.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS3,
            (&raw mut o3).cast(),
            size_of_val(&o3) as u32,
        );
        let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        let _ = dev.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut o5).cast(),
            size_of_val(&o5) as u32,
        );
        let mut o7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        let _ = dev.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS7,
            (&raw mut o7).cast(),
            size_of_val(&o7) as u32,
        );
        let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        let has_o16 = dev
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS16,
                (&raw mut o16).cast(),
                size_of_val(&o16) as u32,
            )
            .is_ok();
        let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: D3D_SHADER_MODEL_6_7,
        };
        if dev
            .CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut sm).cast(),
                size_of_val(&sm) as u32,
            )
            .is_err()
        {
            sm.HighestShaderModel = D3D_SHADER_MODEL_6_6;
            let _ = dev.CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut sm).cast(),
                size_of_val(&sm) as u32,
            );
        }

        // Probe max shader-visible CBV/SRV/UAV descriptor heap
        let mut max_heap = 0u32;
        for count in [2_000_000u32, 1_000_000, 500_000] {
            if dev
                .CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: count,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .is_ok()
            {
                max_heap = count;
                break;
            }
        }

        // Probe CPU-visible L1 VRAM (ReBAR / GPU Upload Heap)
        let mut rebar_heap: Option<ID3D12Heap> = None;
        let rebar_probe = dev
            .CreateHeap(
                &D3D12_HEAP_DESC {
                    SizeInBytes: 64 << 20,
                    Properties: D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_CUSTOM,
                        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE,
                        MemoryPoolPreference: D3D12_MEMORY_POOL_L1,
                        CreationNodeMask: 1,
                        VisibleNodeMask: 1,
                    },
                    Alignment: 65536,
                    Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                },
                &mut rebar_heap,
            )
            .is_ok();

        println!(
            "D3D12 Capabilities:\n  ShaderModel={:#x} (6.6={:#x})\n  WaveOps={} WaveLaneMin={} WaveLaneMax={} TotalLaneCount={}\n  BarycentricsSupported={} MeshShaderTier={} RaytracingTier={}\n  ResourceBindingTier={} TiledResourcesTier={} ResourceHeapTier={}\n  ROVs={} TypedUAVLoadAdditional={} MinPrecision={:#x} Int64ShaderOps={}\n  DepthBoundsTest={}\n  MaxShaderVisibleDescriptorHeap={}\n  GPUUploadHeapSupported={} CustomWriteCombineL1_64MB={}",
            sm.HighestShaderModel.0,
            D3D_SHADER_MODEL_6_6.0,
            o1.WaveOps.as_bool(),
            o1.WaveLaneCountMin,
            o1.WaveLaneCountMax,
            o1.TotalLaneCount,
            o3.BarycentricsSupported.as_bool(),
            o7.MeshShaderTier.0,
            o5.RaytracingTier.0,
            o0.ResourceBindingTier.0,
            o0.TiledResourcesTier.0,
            o0.ResourceHeapTier.0,
            o0.ROVsSupported.as_bool(),
            o0.TypedUAVLoadAdditionalFormats.as_bool(),
            o0.MinPrecisionSupport.0,
            o1.Int64ShaderOps.as_bool(),
            o2.DepthBoundsTestSupported.as_bool(),
            max_heap,
            has_o16 && o16.GPUUploadHeapSupported.as_bool(),
            rebar_probe,
        );
    }
}
