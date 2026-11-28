# BENCHMARKS — VICTORY Polaris (RX 580 2048SP)

Todas as medições abaixo são **reais em cena 3D** (com `draws/frame >= 400`, nunca menus ou telas pretas), gravadas em CSV a 1 Hz por `crates/victory-gpu/src/telemetry.rs` no hardware **AMD Radeon RX 580 2048SP (`8170 MiB` VRAM, Adrenalin 26.11.2, Agility SDK 1.620, 12 threads AVX2, 24 GB RAM)**.

## Tabela Comparativa (Engine / Rendered / Generated / Presented FPS)

| Run / Build | Output | Scene | Engine FPS | Rendered FPS (min–max) | Generated FPS | Presented FPS | 1% Low | Frame Avg / P95 (ms) | CPU Submit (ms) | GPU Busy / Wait (ms) | Copy Up / Back (ms) | Draws / Dropped | Peak VRAM (MB) | Peak RAM WS (MB) | Faults/s | FG Cost (ms) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Baseline `rodar_universal.bat` (antes) | 1280x720 | 1280x720 | ~1.12 | ~1.12 | 0.00 | ~1.12 | — | 891.7 | — | — | — | 3788 / ~380 PSO | ~6800 | ~21000 | — | 0.00 |
| `diag_9_720p_world` (diag + MeshScratch32M) | 1280x720 | 1280x720 | 1.44 | 1.44 (0.25–2.89) | 0.00 | 1.44 | 1.10 | 858.0 / 1086.8 | 289.2 | 241.2 / — | 100.1 / 72.6 | 2997 / 1508 | 5410/7402 | 5499* | 445.236 | 0.00 |
| `rel_720p_scene720p` (release puro) | 1280x720 | 1280x720 | 2.35 | 2.35 (0.44–2.99) | 0.00 | 2.35 | 1.90 | 486.5 / 612.1 | 93.1 | 180.7 / — | 41.1 / 7.45 | 3100 / 1114 | 5937/7351 | 18448 | 134.833 | 0.00 |
| `rel_720p_scene480p` (release puro) | 1280x720 | 854x480 | 2.55 | 2.55 (0.95–2.97) | 0.00 | 2.55 | 1.99 | 408.9 / 562.5 | 92.7 | 151.0 / — | 44.5 / 8.44 | 2884 / 912 | 5257/7402 | 18488 | 116.752 | 0.00 |
| `warm_480p_native` (2009 PSOs + wait=5ms) | 1280x720 | 854x480 | 2.61 | 2.61 (1.37–3.45) | 0.00 | 2.61 | 1.98 | 407.1 / 578.0 | 136.4 | 218.2 / — | 60.3 / 12.08 | 5296 / 570 | 5319/7402 | 17663 | 55.104 | 0.00 |
| `warm_360p_native` (2009 PSOs + wait=5ms) | 1280x720 | 640x360 | 3.33 | 3.33 (0.94–4.52) | 0.00 | 3.33 | 2.27 | 338.7 / 474.8 | 123.0 | 215.4 / — | 59.6 / 11.31 | 4760 / 722 | 5068/7402 | 16892 | 78.570 | 0.00 |
| `warm_240p_floor` (piso diagnóstico) | 1280x720 | 426x240 | 3.55 | 3.55 (1.76–5.10) | 0.00 | 3.55 | 2.46 | 294.8 / 418.3 | 117.3 | 187.5 / — | 58.6 / 12.59 | 4409 / 723 | 4966/7402 | 17268 | 74.666 | 0.00 |
| `ab1_guard_port_480p` (`PORT_CONSTANTS` + `FAULT_UNLOCKED`) | 1280x720 | 854x480 | 3.05 | 3.06 (1.97–4.25) | 0.00 | 3.06 | 2.10 | 339.5 / 504.0 | 133.5 | 238.4 / — | 60.1 / 5.97 | 4830 / 783 | 5071/7402 | 17676 | 72.745 | 0.00 |
| `polaris_v2_480p_fg2x` (Agility 1.620 + FG 2x síncrono) | 1280x720 | 854x480 | 3.15 | 3.15 (0.68–4.45) | 3.15 | 6.29 | 2.44 | 383.2 / 772.7 | 121.5 | 209.2 / 151.5 | 63.6 / 5.56 | 4738 / 810 | 5134/7402 | 9041 | 122.798 | 137.24 |
| `polaris_v2_360p_fg4x` (Agility 1.620 + FG 4x síncrono) | 1280x720 | 640x360 | 3.22 | 3.22 (1.26–4.27) | 9.65 | 12.86 | 2.80 | 342.3 / 645.1 | 121.9 | 197.7 / 146.5 | 60.8 / 5.36 | 4652 / 756 | 5015/7402 | 10644 | 107.537 | 144.41 |
| `polaris_v3_480p_fg4x` (Batch 64M + FG 4x assíncrono) | 1280x720 | 854x480 | 2.52 | 2.52 (0.60–3.41) | 7.56 | 10.08 | 2.15 | 441.9 / 661.3 | 136.5 | 230.0 / 24.9 | 58.0 / 22.13 | 5399 / 630 | 5245/7402 | 16469 | 90.131 | 2.60 |
| `polaris_v3_360p_fg4x` (Batch 64M + FG 4x assíncrono) | 1280x720 | 640x360 | 2.82 | 2.82 (1.79–3.57) | 8.47 | 11.29 | 2.41 | 366.7 / 441.6 | 122.9 | 233.4 / 21.6 | 58.2 / 29.89 | 5443 / 553 | 5154/7402 | 9680 | 81.873 | 1.87 |
| **`polaris_v3_15min_stability` (920s / 796 amostras, FG Adaptive)** | **1280x720** | **854x480** | **3.68** | **3.68 (0.93–6.99)** | **11.03** | **14.70** | **3.28** | **286.1 / 319.4** | **61.45** | **189.5 / 1.12** | **24.45 / 17.70** | **4831 / 440** | **5572/7402** | **13327** | **16.278** | **1.11** |

\* Em `diag_9_720p_world`, `RAM WS` ficou artificialmente em `5.499 MB` devido a `K32EmptyWorkingSet` rodando a cada 1,5 s e causando `445.236` page faults/s.

## Conclusões do Perfilamento `-GpuTiming` (`gpu_timing_480p`) e da Estabilidade 15 min
- **Estabilidade contínua validada**: `920 s` (15 min 20 s) em gameplay 3D ativo (`4.831` draws/frame médios) com **`0` crashes, `0` device removals, `0` hangs**, `VRAM = 5.572 / 7.402 MB`, `Faults/s = 16.278` (-96,3% vs `diag_9`).
- **Impacto do Polaris FG Assíncrono (`host.execute_own`)**: `fg_cost` caiu de `144.41 ms` -> **`1.11 ms`** (**-99,2%**) e `gpu_wait` caiu de `146.5 ms` -> **`1.12 ms`** (**-99,2%**).
- **Latência estimada final**: caiu de `833.6 ms` (`v2`) -> **`491.7 ms`** (`v3_15min_stability`).
- **Logs, CSVs e capturas PNG brutos**: preservados em `D:\victory-polaris\logs\`.
