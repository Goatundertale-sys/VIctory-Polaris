# Victory Polaris RX 580 Edition

Fork e otimização extrema de desempenho e compatibilidade do **Victory** voltado para **AMD Radeon RX 580 2048SP / Polaris (GCN4, 8 GB GDDR5, Wave64, sem Mesh Shaders, sem Barycentrics em hardware, sem Ray Tracing e sem Conservative Rasterization)**.

## Principais Recursos Implementados
- **Geometria 3D completa na RX 580 (`0` PSOs recusados `0x80070057`)**:
  - Lowering non-barycentric (`SV_Barycentrics` -> `loadInput.f32` + `DerivCoarseX/Y`), desempacotamento de `SV_IsFrontFace`, emulação Mesh -> Compute + Vertex (`VMC2`) Wave64.
  - Fallback automático `host_rasterizer()` em `crates/victory-gpu/src/pipeline/host.rs` desativando `ConservativeRaster` em GPUs GCN4 sem suporte em hardware.
- **Polaris Compute Optical-Flow Frame Generation Assíncrono (`crates/victory-gpu/src/polaris_fg.rs`)**:
  - Pipeline nativo HLSL `cs_5_0` Wave64 (`off | 2x | 3x | 4x | adaptive`) sem dependência de Windows HAGS, NVIDIA Streamline ou Tensor Cores.
  - Submissão não-bloqueante via `host.execute_own()` com anel de 8 command lists (`fg_cost = 1.1 ms`, `gpu_wait = 1.1 ms`), proteção de HUD/legendas, detecção de corte de cena, CAS espacial fundido e `DXGI_PRESENT_ALLOW_TEARING`.
- **Estabilidade em 8 GB GDDR5 (validada > 15 min contínuos com `0` crashes)**:
  - `SHARED_MESH_SCRATCH` (`64 MiB`) + batching de `mesh_compute_indirect` (`Converter::record_batch`), economizando ~5,97 GiB de VRAM na entrada do mundo.
  - Limite de pools de command allocators (`low_vram_host()`), correção de `VICTORY_CARD_WINDOWS_MB` para placas de 8 GB e eliminação do thrashing de `K32EmptyWorkingSet` (`445k -> 16k` page faults/s).
- **Iluminação Interna Híbrida (`crates/victory-gpu/src/ambient.rs`)**:
  - `VICTORY_AMBIENT_FLOOR` (piso mínimo suave com oclusão de cantos `* open` para eliminar ambientes internos pretos sem estourar áreas iluminadas) + filtro anti-magenta aprimorado.

## Como Compilar e Usar
1. Instale o Rust toolchain (`rustup` / `cargo`) e compile em `--release`:
   ```powershell
   cargo build --release -p victory
   ```
2. Copie `target/release/victory.exe` como `victory-polaris.exe` junto ao launcher `scripts/rodar_polaris_rx580.bat` e ajuste os caminhos em `scripts/victory-polaris.toml.example`.
3. Execute `rodar_polaris_rx580.bat` e escolha o perfil **`[1] Polaris Adaptativo`**.

## Documentação e Benchmarks
Veja a pasta [`docs/`](docs/) para os relatórios completos (`PROGRESS.md`, `BENCHMARKS.md`, `OPTIMIZATION_LOG.md`, `FRAME_GENERATION.md`, `NEXT_STEPS.md`).
