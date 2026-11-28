# MEMORY_ANALYSIS — VICTORY Polaris (RX 580 2048SP)

## Perfil de Hardware
- **GPU**: AMD Radeon RX 580 2048SP — `8.170 MiB` VRAM dedicada (`7.402 MiB` DXGI local budget), `12.259 MiB` shared system memory, PCIe BAR legado de 256 MB (sem ReBAR 8 GB).
- **Sistema**: `24.519 MiB` RAM física, pagefile fixo `48–80 GB` (`commit_limit_mb = 73.671`).

## Principais problemas encontrados e resolvidos
1. **Explosão de Command Allocators (`7.426 MB` RAM pinada -> `138 MB`)**:
   - Pools padrão (`IDLE=512`, `PRELUDES=256`, `BACKS` ilimitado) acumulavam `1.223` `HostList`s vivos (~6 MB cada no driver AMD). Com `low_vram_host()` e aquisição lazy em `Reset()`, caiu para `58` listas (`138 MB`).
2. **Limite de 16.384 alocações WDDM (`VICTORY_TEXTURE_POOL=0`)**:
   - Desligar o pool de texturas excedia o limite de handles WDDM da AMD. Reativar `VICTORY_TEXTURE_POOL=1` com `VICTORY_KEEP_FREED=0`, `VICTORY_RIPE_BLOCKS=0`, `VICTORY_BUFFERS_AHEAD=0` eliminou `no host texture` e manteve ~30 blocos de 64 MiB.
3. **Vazamento de `6,0 GiB` de VRAM em `MeshRing` na entrada do mundo (`frame=5667`)**:
   - `HostList::mesh_slice` alocava fatias distintas de `8 MiB` por `ExecuteIndirect(DispatchMesh)` (~750 chamadas = `6.000 MiB`), fazendo a VRAM saltar de `2.927 MB` para `8.905 MB` e derrubando a RAM física livre para `65 MiB` (`0x8007000E`).
   - Substituído por `SHARED_MESH_SCRATCH` (buffer único de `32 MiB` em `D3D12_HEAP_TYPE_DEFAULT`), estabilizando a VRAM em **`4.856–5.410 MB / 7.402 MB`** (`~2,0–2,5 GB` livres!).
4. **Thrashing de `K32EmptyWorkingSet` (`445.236` faults/s -> `55k–74k` faults/s)**:
   - Chamar `K32EmptyWorkingSet` com `phys < 3072 MiB` esvaziava o working set inteiro a cada 1,5 s. Restringir para `< 384 MiB` restaurou a estabilidade do working set.
5. **Working Set atual em gameplay 3D**:
   - `VRAM`: **4.856–5.319 / 7.402 MB** (controlado, 0 eviction storms).
   - `RAM WS`: **14,5–17,6 GB** (`Private`: **18,3–20,8 GB**, `Commit` livre: `> 28 GB`). Para manter `RAM WS <= 16 GB` com folga em sistemas de 16 GB, recomenda-se manter `VICTORY_TEXTURE_BUDGET_MB=1024`, `VICTORY_INPLACE_MB=1024` e `VICTORY_STAGING_MAX_MB=32`.
