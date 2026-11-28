# ARCHITECTURE — VICTORY Polaris Edition

## Layout de Diretórios (Não-destrutivo)
- **`C:\Games\Victory\`** (pasta principal do usuário — arquivos originais preservados):
  - `victory-polaris.exe`: binário Polaris `--release` (copiado de `D:\victory-polaris\target\release\victory.exe`).
  - `victory-polaris.toml`: aponta para `C:\Games\Victory\victory-data\game`, `D:\victory-polaris\cache` e `C:\Games\Victory\victory-data\data`.
  - `rodar_polaris_rx580.bat`: launcher interativo com 5 perfis Polaris + `warm` + recompilação automática.
  - `progresso-rx580\docs\`: documentação técnica persistente.
  - Preservados sem alteração: `victory.exe`, `rodar_universal.bat`, `rodar_universal-MELHOR-ESTAVEL.cmd`, `settings.xml`, saves originais.
- **`D:\victory-polaris\`** (workspace de engenharia & cache em disco `D:`):
  - `polaris-engine\`: código-fonte Rust (`victory-shader`, `victory-gpu`, `victory-hle`, `apps/victory`).
  - `cache\shaders`: 25.689 shaders Polaris + `VMC2` mesh-compute pré-compilados.
  - `cache\pipelines`: biblioteca de PSOs (`early-pipelines.txt`, `warm-done.txt`, `warm-bad.txt`, `static-samplers.txt`).
  - `target\release\victory.exe` e `target\victory-diag.exe`: binários release puro e diagnóstico (`-GpuTiming`).
  - `logs\`: CSVs de telemetria 1 Hz, logs e capturas PNG internas.

## Pipeline de Renderização Polaris na RX 580
1. **Patch de Resolução (`apps/victory/src/native_1440p.rs`)**: `VICTORY_POLARIS_OUTPUT` (modo SDR) + `VICTORY_POLARIS_SCENE` (escala temporal interna).
2. **Tradução de Shaders (`crates/victory-shader`)**: GCN4 Wave64 nativo + Mesh -> Compute+Vertex (`VMC2`) + Non-Barycentric Pixel Lowering.
3. **Execução GPU (`crates/victory-gpu`)**:
   - `SHARED_MESH_SCRATCH` (32 MiB `DEFAULT` UAV) para draws mesh-compute diretos e indiretos.
   - `port.rs` (`VICTORY_PORT_CONSTANTS=1`) + `inplace.rs` (`VICTORY_INPLACE=1`) + `watch.rs` (`VICTORY_FAULT_UNLOCKED=1`) + `titlewrite.rs` (`COPY/STORE_BESIDE=1`) para minimizar cópias e lock de guards.
   - `polaris_fg.rs`: CAS Spatial Upscaler + Compute Optical-Flow Frame Generation (`2x/3x/4x/adaptive`) + Tearing Swapchain (3 buffers) + High-Res Waitable Timer + Snapshots PNG em `--release`.
4. **Telemetria (`crates/victory-gpu/src/telemetry.rs`)**: CSV a 1 Hz com separação estrita entre `engine_fps`, `rendered_fps`, `generated_fps` e `presented_fps`.
