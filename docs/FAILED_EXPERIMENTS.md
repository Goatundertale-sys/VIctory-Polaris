# FAILED_EXPERIMENTS — VICTORY Polaris (RX 580 2048SP)

Experimentos testados, medidos e descartados com base em evidência real:

1. **`VICTORY_TEXTURE_POOL=0` + `VICTORY_BUFFERS_AHEAD=4096` (`diag_4`, `diag_5`)**
   - Resultado: excedeu o limite de ~16.384 alocações WDDM do driver AMD (`amdkmdag.sys`), causando falhas `no host texture` (`0x8007000E`). Descartado em favor de `VICTORY_TEXTURE_POOL=1`, `VICTORY_BUFFERS_AHEAD=0`, `VICTORY_KEEP_FREED=0`, `VICTORY_RIPE_BLOCKS=0`.
2. **`K32EmptyWorkingSet` proativo com limite `< 3072 MiB` (`diag_9`)**
   - Resultado: esvaziava o working set inteiro a cada 1,5 s mesmo com `2,7 GB` de RAM livre, causando `445.236` page faults/s e elevando `cpu_submit` para `289 ms`. Descartado; mantido apenas abaixo de `384 MiB` (emergência).
3. **Aplicar `VICTORY_MIP_BIAS` em Static Samplers (`ab2`, `ab3`, `ab4`)**
   - Resultado: alterou o hash da root signature / `static-samplers.txt`, invalidando os `2.009` PSOs pré-aquecidos no `DxCache` da AMD (`dropped` subiu de `569` para `1.569`, `gpu_wait` subiu de `73 ms` para `168 ms`). Revertido nos static samplers; mantido apenas nos samplers dinâmicos (`sampler.rs`).
4. **Piso de auto-desativação do Polaris FG em `4.5 FPS` (`ab3`, `ab4`)**
   - Resultado: como o FPS base em 480p/360p oscilava em `2,5–3,6 FPS`, o FG se autodesligava em >90% dos quadros (`Generated FPS = 0.15–0.55`). Ajustado para `1.5 FPS` no código-fonte.
5. **ReBAR 8 GB / `VICTORY_WC_BAR=1` em massa**
   - Resultado: verificação via `Win32_DeviceMemoryAddress` confirmou que esta placa-mãe/BIOS opera com BAR PCIe legado de 256 MB (sem aperture 64-bit de 8 GB), portanto `D3D12_HEAP_TYPE_GPU_UPLOAD` não substitui `D3D12_HEAP_TYPE_DEFAULT` para buffers multi-GB.
6. **`--console series-s`**
   - Conforme documentado em `RELATORIO-NOITE.md`, sai prematuramente com intro preta neste dump; mantido `--console series-x` com patch customizado `VICTORY_POLARIS_OUTPUT` / `VICTORY_POLARIS_SCENE`.
