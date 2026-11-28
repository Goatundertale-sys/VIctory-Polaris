# KNOWN_BUGS — VICTORY Polaris (RX 580 2048SP)

## Resolvidos nesta fase
- **[RESOLVIDO]** ~380 PSOs `mesh fallback graphics PSO refused` (`0x80070057`) e mundo 3D sem corpos/prédios -> corrigido via non-barycentric lowering + `SV_IsFrontFace` unpacking.
- **[RESOLVIDO]** OOM na entrada do mundo (`0x8007000E`, VRAM 8.905 MB) -> corrigido via `SHARED_MESH_SCRATCH` (32 MiB) + limite de `HostList`s.
- **[RESOLVIDO]** Thrashing de `445.236` page faults/s -> corrigido em `residency.rs`.
- **[RESOLVIDO]** Invalidação de `DxCache` ao usar `VICTORY_MIP_BIAS` -> removido bias de static samplers em `pipeline/samplers.rs` e `pipeline/host.rs` (mantido apenas em samplers dinâmicos `sampler.rs`).

## Limitações / Pontos abertos atuais
1. **3 PSOs de vértice/pixel específicos ainda recusados (`~0.1–1.3` draws/frame)**:
   - `[mesh 38ad582f523fd7cf, pixel d42a2d8a9d2c954a]`, `[vertex 7f4b62129572a14d, pixel 5ad3a82b1c3cc63a]`, `[vertex a67d0bcde30cead3, pixel 5ad3a82b1c3cc63a]`, `[vertex b8fc3874094e2b6d, pixel 91ab4f26e3c6f348]`. Impacto visual mínimo, mas merecem investigação futura.
2. **1 pipeline com hang no compilador AMD (`0743af219ca9056114e8d5aa6f099523`)**:
   - Já isolado em `D:\victory-polaris\cache\pipelines\warm-bad.txt` pelo `victory warm`.
3. **Desempenho renderizado nativo ainda em 3,1–5,1 FPS (abaixo da meta de 30 FPS)**:
   - Gargalo principal restante: `heap_buffer_pass` (`~85–135 ms/frame`), `descriptor::sync` (`~59–130 ms/frame`) e `gpu_busy` (~`80–187 ms/frame` em emulação mesh-compute indireto com 1 barreira UAV+transition por draw indireto).
4. **Recompilação pendente do ajuste final de `polaris_fg.rs`**:
   - Os ajustes de `polaris_fg.rs` (piso `1.5 FPS`, busca `[-4,+4]`) e `pipeline/samplers.rs` foram salvos no código-fonte mas precisam rodar `rodar_polaris_rx580.bat` opção `[7]` (devido ao link quebrado `Downloads\GTA 6` no ambiente do terminal).
