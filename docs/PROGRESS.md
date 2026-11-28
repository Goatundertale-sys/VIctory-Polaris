# PROGRESS — VICTORY Polaris (RX 580 2048SP)

## Versão integrada atual (`C:\Games\VItoriaBr` + `D:\victory-polaris`)
- **Launcher Polaris (novo, não-destrutivo)**: `C:\Games\VItoriaBr\rodar_polaris_rx580.bat`
- **Config Polaris integrada**: `C:\Games\VItoriaBr\victory-polaris.toml` (usa `C:\Games\VItoriaBr\victory-data\game`, cache pré-compilado em `D:\victory-polaris\cache` com 25.689 shaders Polaris + VMC2 mesh-compute, e save/settings originais em `C:\Games\VItoriaBr\victory-data\data`)
- **Binário Polaris compilado e pré-aquecido**: `C:\Games\VItoriaBr\victory-polaris.exe` (carrega automaticamente o **Agility SDK 1.620** de `C:\Games\VItoriaBr\D3D12\D3D12Core.dll`, com **2.079 PSOs** pré-aquecidos no `DxCache`)
- **Baseline original preservado intacto**: `C:\Games\VItoriaBr\victory.exe`, `C:\Games\VItoriaBr\rodar_universal.bat`, `C:\Games\VItoriaBr\rodar_universal-MELHOR-ESTAVEL.cmd`, `C:\Games\VItoriaBr\settings.xml`

## Marcos atingidos e validados
1. **Geometria 3D completa na RX 580 (0 erros `0x80070057` de G-Buffer!)**:
   - Eliminamos a limitação do baseline (`1 FPS / 891.7 ms`, apenas cabelos flutuantes sem corpos/prédios) com lowering non-barycentric (`SV_Barycentrics` -> `loadInput.f32` + `DerivCoarseX/Y`), desempacotamento de `SV_IsFrontFace`, Wave32-em-Wave64 sem barreiras extras e emulação Mesh -> Compute + Vertex (`VMC2`).
   - Os ~380 PSOs `mesh fallback graphics PSO refused` (`0x80070057`) caíram para **0–3** no mundo 3D completo.
   - Mundo 3D completo validado visualmente em múltiplos estágios (incluindo `polaris_v3_480p_fg4x/polaris-frame-3817.png`, `polaris_v3_360p_fg4x/polaris-frame-3673.png` e `polaris_v3_15min_stability/polaris-frame-16261.png`).
2. **Estabilidade contínua validada por > 15 minutos (`920 s` em gameplay 3D real, `0` crashes, `0` device removals)**:
   - `SHARED_MESH_SCRATCH` (`64 MiB` persistente em `DEFAULT` heap com batching de draws indiretos) manteve o pico de VRAM em **`5.572 / 7.402 MB`** durante 15+ minutos contínuos (economia de ~5,97 GiB vs o crash de `8.905 MB`).
   - Limite de pools de command allocators (`HostList` caiu de `1.223` / `7.426 MB` para `58` / `138 MB`).
   - Eliminação do thrashing de `K32EmptyWorkingSet` (`445.236` -> **`16.278` page faults/s**, queda de **96,3%**).
3. **Ganho real de desempenho em 3D (teste contínuo de 15 minutos `polaris_v3_15min_stability`, 796 amostras 1 Hz)**:
   - **Engine / Rendered FPS**: **`3.68` FPS médios** (pico 1s **`6.99 FPS`**, `1% Low = 3.28 FPS`, `Frame Time = 286.08 ms`, `P95 = 319.42 ms`) — ganho real de **3,3x** sobre o baseline (`~1.12 FPS / 891.7 ms`) com geometria completa.
   - **Generated FPS (Polaris Compute Optical-Flow FG Adaptive -> 4x)**: **`11.03` FPS** (`fg_cost = 1.107 ms` com fila assíncrona `host.execute_own`!).
   - **Presented FPS**: **`14.70` FPS médios** (picos até **`~28 FPS`** e final estável em **`17.12 FPS`**) — ganho de **13,1x** em quadros apresentados.
   - **`cpu_submit`**: caiu de `289.2 ms` -> **`61.45 ms`** (**-78,8%**); **`gpu_wait`**: **`1.12 ms`**.
4. **Stack Polaris Nativo completo e integrado**:
   - **CAS Spatial Upscaler** (`VICTORY_POLARIS_CAS=0.6`), **Mip LOD Bias** dinâmico (`VICTORY_MIP_BIAS=0.5`, preservando `DxCache`), **Batching de `mesh_compute_indirect`** (`64 MiB`), **Polaris Compute Optical-Flow Frame Generation Assíncrono** (`VICTORY_POLARIS_FG=off|2x|3x|4x|adaptive` com proteção de HUD/legendas, detecção de corte de cena e `DXGI_PRESENT_ALLOW_TEARING`).

## Status honesto frente à meta de 30 FPS sustentados
- Alcançamos **estabilidade total > 15 min (`920 s`, 0 crashes)**, **geometria 3D completa**, **Polaris FG assíncrono a `1.11 ms`** e **`14.70` Presented FPS médios (picos até ~28 FPS)** a partir de **`3.68` Rendered FPS (pico `6.99` Rendered FPS)**.
- Ainda **não atingimos `>= 30` FPS sustentados contínuos** em todo o percurso: o limitante restante é `gpu_busy = 189.5 ms` nos draws diretos `mesh_compute_draw` (onde cada `DispatchMesh` ainda alterna compute→barreira→raster→barreira individualmente) e `cpu_submit = 61.5 ms`.
