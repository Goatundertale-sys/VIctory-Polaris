# SHADER_PATCHES — VICTORY Polaris (RX 580 2048SP)

## 1. Correções de Tradução GCN4/Polaris (`crates/victory-shader`)
- **Non-Barycentric Pixel Lowering (`io.rs`, `emit/lower.rs`, `emit/mod.rs`)**:
  - RX 580 reporta `BarycentricsSupported = false` e recusava ~380 shaders G-Buffer (`PS_DeferredTextured_*`, `PS_PropFoliageDeferred_*`) com `0x80070057`.
  - Solução: rastreamento de cópias `v_mov_b32` de VGPRs baricêntricos no bloco 0, substituição de `attributeAtVertex` (opcode 137) por `loadInput.f32` no centro do pixel + `DerivCoarseX`/`DerivCoarseY` (opcodes 83/84), remoção de `SV_Barycentrics` (`kind == 28`) da assinatura `ISG1` e desempacotamento de `SV_IsFrontFace` (`kind == 13`) para linha própria quando compartilhava linha com `TEXCOORD` linear.
  - Validação: 100% dos 25.689 shaders compilados e armazenados em `D:\victory-polaris\cache\shaders` com fallbacks `VMC2`.

## 2. Passes Otimizados / Desligados por Perfil (`crates/victory-gpu`)
- **`VICTORY_BVH_BUILDER=0` + `VICTORY_RT_RESOLVE=0`**: desativa construção de BVH e ~1.000 shaders `CS_RaytracingResolve` sem utilidade na RX 580 (`RaytracingTier=0`).
- **`VICTORY_WATER_LIGHT=0`**: desativa `CS_TransmissionVolumetrics_Tiled` (`5dc3b25986622949`) e `_Tiled_LocalLights` (`6f225b641c5b0708`), que consumiam ~15 ms em uma RTX 5070 (~60 ms na RX 580).
- **`VICTORY_LEAVE_OUT=02384a60fda6f2d0,731a39171b568298`**: omite `CS_DefragHeap_ComputeRelocations` e heat haze problemático.
- **`VICTORY_AMBIENT=0.8`, `VICTORY_AMBIENT_AIR=1.5`, `VICTORY_AMBIENT_SPECULAR=1`**: preserva iluminação indireta e reflexos sem ray tracing.
- **Cadência Adaptativa (`VICTORY_POLARIS_CADENCE=1|2` + `VICTORY_POLARIS_CADENCE_HASHES`)**: permite executar passes secundários temporais (`CS_CacheScreenSpaceRadiance`, `CS_AccumulateLocalLightInscatteringVolume` e hashes customizados) a cada 2 ou 3 quadros em `draw.rs`.
- **Blacklist automática de Hang (`warm-bad.txt`)**: `0743af219ca9056114e8d5aa6f099523` identificado com hang de 180 s no compilador AMD e isolado por `victory warm`.
