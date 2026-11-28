# OPTIMIZATION_LOG — VICTORY Polaris (RX 580 2048SP)

Registro cronológico de todas as otimizações implementadas, validadas e mantidas em `D:\victory-polaris\polaris-engine` e integradas em `C:\Games\VItoriaBr\victory-polaris.exe`.

1. **Probe de hardware Polaris (`crates/victory-gpu/src/polaris_probe.rs`)**
   - Confirmou na RX 580 2048SP: `SM 6.7`, `Wave64 (64/64)`, `BarycentricsSupported=false`, `MeshShaderTier=0`, `RaytracingTier=0`, `TypedUAVLoadAdditional=true`, `ResourceBindingTier=3`, `8170 MiB` VRAM, PCIe BAR legado 256 MB, Agility SDK `1.620` via `C:\Games\VItoriaBr\D3D12\D3D12Core.dll`.
2. **Lowering Non-Barycentric + `SV_IsFrontFace` + Wave64 Mesh->Compute+Vertex (`crates/victory-shader`)**
   - Rastreamento de cópias `v_mov_b32` em `io.rs`, substituição de `SV_Barycentrics`/`attributeAtVertex` por `loadInput.f32` + `DerivCoarseX`/`DerivCoarseY` em `emit/lower.rs`, remoção de `kind == 28` e desempacotamento de `SV_IsFrontFace` (`kind == 13`) em `emit/mod.rs`.
   - Resultado: ~380 PSOs `0x80070057` recusados -> **0–3**; geometria 3D completa renderizada na RX 580.
3. **Limite de Command Allocators (`crates/victory-gpu/src/list.rs`, `list/thin.rs`, `host.rs`)**
   - `low_vram_host()` (`<= 9216 MiB`): `IDLE` cap `32`, `PRELUDES` cap `32`, `BACKS` cap `24`, aquisição lazy de `HostList` em `Reset()`.
   - Resultado: `HostList`s vivos caíram de `1.223` (`7.426 MB` RAM pinada) -> **`58` (`138 MB`)**.
4. **Shared Mesh-Compute Scratch (`32 MiB -> 64 MiB`) + Batching de `mesh_compute_indirect` (`crates/victory-gpu/src/host.rs`, `mesh_indirect.rs`, `draw.rs`)**
   - Substituiu a subalocação por-draw em `MeshRing` (que alocava `~6,0 GiB` de VRAM `DEFAULT` em `frame=5667`) por um buffer persistente `SHARED_MESH_SCRATCH` (`64 MiB`) e agrupou múltiplos registros indiretos em `Converter::record_batch` + `mesh_compute_indirect` com fatias adjacentes (`1` troca de PSO e `1` barreira `UAV->SRV->UAV` por lote).
   - Resultado: pico de VRAM caiu de **8.905 MB (OOM/crash)** -> **`5.015–5.572 / 7.402 MB`** (**-5,97 GiB**), zero crashes em 15+ min contínuos.
5. **Default `VICTORY_CARD_WINDOWS_MB` para placas de 8 GB (`crates/victory-gpu/src/shadow.rs`)**
   - Corrigiu corte `>= 8192 MiB` -> `6144 MiB` (placas 8 GB reportam budget DXGI de `~7.402 MiB`), alocando `768 MiB` em GDDR5 local (`224 GB/s`).
6. **Correção do thrashing `K32EmptyWorkingSet` (`crates/victory-gpu/src/residency.rs`)**
   - Limitou `trim_working_set` apenas para emergência real (`< 384 MiB` RAM física livre), reduzindo page faults/s de `445.236` -> **`16.278`** (**-96,3%**).
7. **Build `--release` puro + `VICTORY_PIPELINE_WAIT_MS=5` + `victory-polaris warm --used --jobs 12`**
   - Removeu overhead de `--features diagnostics` e pré-compilou `2.079` PSOs no `DxCache` da AMD para `C:\Games\VItoriaBr\victory-polaris.exe` sob Agility SDK 1.620 (`188 s`, `0` hangs).
8. **Zero-copy in-place & lock-free guards (`VICTORY_PORT_CONSTANTS=1`, `VICTORY_INPLACE=1`, `VICTORY_FAULT_UNLOCKED=1`, `VICTORY_COPY_BESIDE=1`, `VICTORY_STORE_BESIDE=1`, `HEAP_ROUND=64`)**
   - Reduziu `cpu_submit` de `289.2 ms` -> **`61.45 ms`** (**-78,8%**) e `copy_up` de `100.1 ms` -> **`24.45 ms`** (**-75,6%**).
9. **Polaris Spatial CAS + Compute Optical-Flow Frame Generation Assíncrono (`crates/victory-gpu/src/polaris_fg.rs`, `host.rs`, `sampler.rs`)**
   - `VICTORY_POLARIS_CAS=0.6`, `VICTORY_MIP_BIAS=0.5` (somente samplers dinâmicos, preservando `DxCache`), `VICTORY_POLARIS_FG=off|2x|3x|4x|adaptive` com busca optical-flow `[-4,+4]`, anel de 8 command lists com `host.execute_own` (não-bloqueante) e swapchain de 3 buffers com `DXGI_PRESENT_ALLOW_TEARING`.
   - Resultado: `fg_cost` caiu de `144.41 ms` -> **`1.11 ms`**, `gpu_wait` caiu de `146.5 ms` -> **`1.12 ms`**, atingindo **`14.70` Presented FPS médios (picos ~28 FPS)** sustentados por `920 s` contínuos.
