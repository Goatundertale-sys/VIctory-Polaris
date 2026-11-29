# Relatório de Otimização — GTA VI (Xbox Series) no Victory Polaris (RX 580 + Xeon sem AVX2)

> Documento consolidado com medições reais de telemetria (`polaris_telemetry.csv`) e logs (`log_polaris_sde.txt`) nesta máquina.

---

## 1. Ambiente de Hardware Medido

| Componente | Especificação | Impacto no Jogo |
|---|---|---|
| **CPU** | Intel Xeon E5-2650 v2 (8 threads, Ivy Bridge, **sem AVX2**) | Exige **Intel SDE 10.13.1 (`-hsw`)** para emular AVX2 por software |
| **GPU** | AMD Radeon RX 580 2048SP (8 GB GDDR5, Polaris / GCN4, SM 6.7, Wave64, sem Mesh Shader, sem Barycentrics) | **Não é o gargalo principal** (`GPU BUSY` já chega a `243–450 ms`) |
| **RAM** | 16 GB DDR3 físicos | O jogo + Victory + SDE comprometem **~28–31 GB** |
| **Disco de Paginação** | `D:\pagefile.sys` (32 GB) em **HD mecânico de 5400 RPM** (`C:` SSD 120 GB tem apenas ~4 GB livres) | **Gargalo nº 1** — causa travamentos de 2 a 15 s por frame |

---

## 2. Os 3 Principais Gargalos Reais

### 2.1 Paginação no HD Mecânico de 5400 RPM (`D:\pagefile.sys`) — **Maior gargalo**
- Mesmo em PCs fortes sem Intel SDE (ex.: Ryzen 7 X3D + RTX 5070), GTA VI + Victory consomem **22–25 GB** de memória privada.
- Somando o cache JIT de tradução do **Intel SDE (~5 GB)**, o processo chega a **28–31 GB** de commit em um PC com **16 GB físicos**.
- Com isso, **5,8 a 6,7 GB** ativos ficam constantemente no `D:\pagefile.sys` (HD 5400 RPM), gerando **3.000 a 108.000 page faults/segundo**.
- **Consequência medida:** copiar apenas **~90–125 MB** no `copy_up` leva **2.000 a 10.000 ms**, e copiar meros **2–3 MB** no `copy_back` leva **500 a 4.000 ms** (velocidade efetiva de ~1–10 MB/s por seek de HD, em vez de ~40.000 MB/s da RAM).

### 2.2 Emulação de AVX2 pelo Intel SDE
- O Xeon E5-2650 v2 não possui instruções AVX2 nativas.
- Todo o código da engine do GTA VI roda sob tradução dinâmica do Intel SDE, o que multiplica o custo de CPU, consome ~5 GB extras de RAM para cache JIT e impõe um teto físico baixo de FPS de CPU mesmo sem gargalo de GPU.

### 2.3 Por que a RX 580 fica ociosa (e baixar a resolução não melhora o FPS)
- Na telemetria em mundo aberto, a RX 580 termina o trabalho gráfico em **`243–450 ms`** (o equivalente a **~2,2 a 4,1 FPS reais só de GPU**, ou **~4–8 FPS com Frame Gen 2x**).
- Porém, ela passa **85–95% do tempo parada** esperando o CPU (`SUBMIT BUSY` de **2.000 a 10.000 ms**) terminar as cópias e os page faults no HD.
- **Por isso alterar a resolução (`1080p`, `720p`, `540p`, `480p`, `360p`) praticamente não altera o FPS final:** você alivia a RX 580 (que já estava esperando), enquanto o gargalo real continua sendo **CPU (SDE) + RAM/HD**.

---

## 3. O que FUNCIONOU (comprovado em testes e logs)

| Otimização / Correção | Onde foi aplicada | Resultado Real Medido |
|---|---|---|
| **Desativar page guards/VEH no SDE** (`VICTORY_NO_PAGE_GUARDS=1`, `SAFE_COPY=0`, `SOFT_VIEWS=0`) | `watch.rs`, `safecopy.rs`, `JOGAR-POLARIS-SDE.bat` | Eliminou os crashes de `inconsistent instrumentation` do Intel SDE |
| **Relaxar watchdog de 30 s -> 300 s em memória** (`VICTORY_WATCHDOG_SECS=300`) | `victory-loader/src/windows.rs` | Zerou os crashes `0xC0000005` do watchdog do jogo em carregamentos lentos |
| **Bypass offline de `XblAchievements*`** | `victory-hle/src/modules/xasync.rs` | Eliminou crashes `0xC0000005` ao tentar atualizar conquistas offline |
| **Tradução prévia dos 25.689 shaders + pré-aquecimento nativo de 1.849 PSOs fora do SDE** | `E:\victory-polaris-data\cache\` (`host-pipelines.bin`) | Removeu quase toda compilação de shaders em tempo real sob SDE |
| **Rastreamento estático por bloco de 64 KiB + invalidação por faixa de endereço** (`VICTORY_SDE_STATIC_POLL=8..32`) | `shadow.rs`, `watch.rs` | Derrubou `copy_up_mb` de **`5.200 MB/frame` → `85–125 MB/frame`** (~50× menos dados!) e tempos de frame de `80–509 s` para `2,7–10 s` |
| **Series S com bypass do FSR4 (`VICTORY_SERIES_S_TEMPORAL=1`)** | `native_1440p.rs`, `run.rs` | Mantém perfil **Xbox Series S** (UI **1080p nativa sem bugs** + presets leves) usando o **Renderer 6 (temporal nativo)** — **52 minutos rodando sem crash, sem pisca-pisca e com gráficos limpos** |
| **Desativar `K32EmptyWorkingSet` proativo no modo SDE** | `residency.rs` | Parou de despejar 10 GB da RAM para o HD de uma só vez; RAM ativa subiu e estabilizou em `9,5–11,8 GB` |
| **`DisableProcessWindowsGhosting()`** | `host.rs` | Impede o Windows de congelar/fechar a janela `Americas` com erro `-805306369` (`0xCFFFFFFF`, "Não está respondendo") |
| **`VICTORY_INPLACE=0` + `VICTORY_FRAME_INTERVAL_MS=16.667` + `ASYNC_SUBMIT=1` + VRAM equilibrada** (`CARD_BUFFERS_MB=1024`, `CARD_WINDOWS_MB=512`, `TEXTURE_BUDGET_MB=2048`) | `JOGAR-POLARIS-SDE.bat` | Reduziu commit privado de `31,8 GB` para **`28,1–29,8 GB`** (`-2 a -3,6 GB`) e manteve VRAM limpa em `5,0–5,7 / 7,4 GB` |
| **Redução segura de texturas/LOD e remoção do `manualMipBias=-1.5`** | `settings.xml` (`manualMipBias=0.5`, `texLodScale_Global=1.5`, `lodScale=0.65`, `grassLod=0.4`, `motionBlur=false`, `waterReflectionSSR=false`) | Reduziu peso na RX 580 (`GPU BUSY` caiu de `587–1400 ms` para **`243–450 ms`**) |

---

## 4. O que NÃO FUNCIONOU (ou piorou / causou crash)

| Tentativa | O que aconteceu | Por que falhou |
|---|---|---|
| **Alterar a resolução da cena (`1080p / 720p / 540p / 480p / 360p`)** | Quase **nenhum ganho real de FPS** | O jogo está limitado por **CPU (SDE) + pagefile no HD**, não por pixels na RX 580 |
| **Series S padrão sem bypass do FSR4 (`Renderer 7`)** | Tela piscando branco/preto/verde/azul + crash `0xC0000005` em `amdxc64.dll+0x14c6516` | Carrega `amd_fidelityfx_upscaler_xbox.dll` (FFX FSR4 ACO); `DeserializeComputePipelineStateX` falha na Polaris RX 580 |
| **Series X com saída reduzida (`720p`) / upscaling forçado** | Interfaces/dicas gigantes, cortadas ou desalinhadas | O layout de UI do Series X espera 1080p/1440p/4K; o perfil Series S nativo (com Renderer 6) resolve isso |
| **`VICTORY_INPLACE=1` (RAM direta na GPU) em 16 GB de RAM** | Sem ganho e risco de piora (no guia: `55,5 → 71,4 ms`, ~29% pior) | Embora a RX 580 passe na sonda `ID3D12Device13`, abrir heaps in-place **trava páginas na RAM física** (reduzindo RAM livre em 16 GB) e obriga a GPU a ler via PCIe |
| **`VICTORY_PLACED_ORDER=1` + `CARD_BUFFERS_MIN_KB=64` + `CARD_AWAKE=0`** | Reset do driver da GPU (`-2005270523` / `0x887A0005` / `0x887A0006` `DXGI_ERROR_DEVICE_HUNG`) | Reordenação não testada em produção + excesso de buffers pequenos no fluxo `card` causou travamento/TDR de >2 s na RX 580 |
| **Aumentar demais o uso de VRAM (`CARD_BUFFERS_MB=1536`, `CARD_WINDOWS_MB=1280`, `TEXTURE_BUDGET_MB=2560`)** | `VRAM` subiu para `6,2 GB`, mas `gpu_busy_ms` deu picos de **`3.909 ms`** e o commit de RAM **não baixou** | Cada buffer `card` na VRAM cria uma cópia espelho (`staging`) na RAM; acima de ~6 GB numa placa de 8 GB começa despejo de VRAM |
| **Desligar `<rtDynamicShadows value="false" />` no `settings.xml`** | Chão e grama ficaram totalmente **pretos** | Faz parte do pipeline de iluminação/sombras da engine; foi restaurado para `true` |
| **Fazer o jogo "ler RAM e VRAM como memória única de console"** | Impossível em hardware PC com Xeon sem Resizable BAR | No Xbox, CPU e GPU compartilham fisicamente a mesma GDDR6; no PC, a CPU não pode usar os 8 GB da RX 580 como RAM comum |
| **Mover `shaders.rpf` / `textures.rpf` para o SSD `C:`** | Inviável / pouco efeito | O SSD `C:` só tem ~4 GB livres e os shaders já estão traduzidos em cache; o gargalo de disco real é o `pagefile.sys` no HD |

---

## 5. O que realmente destrava mais FPS a partir daqui

Do lado de **software** no Victory, os maiores gargalos sem quebra visual já foram eliminados (o jogo já chegou a rodar **52 minutos seguidos** com `GPU BUSY` de `243 ms` e `copy_up_mb` reduzido em 50×). Os limites restantes são **físicos do sistema**:

1. **Mover `pagefile.sys` do HD (`D:`) para um SSD** *(maior ganho possível mantendo o mesmo PC)*: liberar ~25–30 GB no `C:` (ou usar outro SSD) tira os travamentos de 2–10 s causados pelos page faults no HD de 5400 RPM.
2. **Mais RAM física (32 GB DDR3):** elimina quase toda paginação em disco, mantendo os ~28–30 GB do processo residentes na RAM.
3. **CPU com AVX2 nativo:** elimina completamente o Intel SDE (tira ~5 GB de RAM do cache JIT e remove a emulação por software de CPU).
4. **Opcional no Windows (`TdrDelay`):** se ocorrer reinício de driver em picos de cena pesada (> 2 s), definir `TdrDelay = 10` (DWORD decimal) em `HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers` e reiniciar evita timeouts falsos de 2 s do Windows.

---

## 6. Arquivos e Backups Principais

- **Launcher atualizado:** `E:\victory-polaris-rx580\JOGAR-POLARIS-SDE.bat` (use a **opção `[1]`**: Series S + UI 1080p nativa + Renderer 6 temporal + FG 2x)
- **Configuração gráfica do save:** `E:\victory-polaris-data\data\7952987A\storage\settings\settings.xml`
- **Telemetria e logs:** `E:\victory-polaris-rx580\polaris_telemetry.csv` e `E:\victory-polaris-rx580\log_polaris_sde.txt`
- **Backups preservados:** `E:\victory-polaris-data\backup-*` e `E:\victory-polaris-data\data-backup-20261128`

---

## 7. Camada Nativa Ivy Bridge (Eliminação Total do Intel SDE no Xeon E5-2650 v2)

Para remover o overhead de CPU e os ~5 GB de JIT/RAM do Intel SDE, foi implementada uma camada nativa em três níveis em `crates/victory-loader` (ativada via `VICTORY_IVYBRIDGE_NATIVE=1` e `VICTORY_IVYBRIDGE_MANIFESTS`, mantendo `JOGAR-POLARIS-SDE.bat` intacto como fallback):

1. **Camada 0 (`ivybridge_rewrite.rs`) — Substituições in-place AVX2 → AVX1 (0 overhead):**
   - **63.235 pontos** em `game_scarlett_master.exe` (+ **514** nas DLLs do título) reescritos no carregamento para equivalentes AVX1 bit-idênticos de mesmo tamanho (`vpand/vpandn/vpor/vpxor`, `vinserti128/vextracti128`, `vperm2i128`, `vpblendd -> vblendps`, `vpmaskmovd/q -> vmaskmovps/pd`, `vbroadcasti128 -> vbroadcastf128`, `vbroadcastss/vpbroadcastd/vpbroadcastq`, `vpunpck*`).
2. **Camada 2 (`ivybridge_jit.rs` + `ivybridge_manifest.rs`) — Stubs Nativos W^X no carregamento:**
   - **329.545 stubs nativos** em `game_scarlett_master.exe` (+ **2.462** nas DLLs) gerados em **215 ms** usando apenas **17,5 MB** de memória executável `PAGE_EXECUTE_READ` (contra ~5 GB de JIT no Intel SDE):
     - **12.206 stubs** para `LZCNT`/`TZCNT` (incluindo funções leaf fora de `.pdata` que seriam aliases silenciosos de `BSR`/`BSF` no Ivy Bridge; apenas 36 sites de 4 bytes usam `UD2` + tabela VEH);
     - **316.158 stubs** de instrução única (`BMI1`, `BMI2`, `FMA3`, `MOVBE`, splitter AVX2 2×128-bit, `vpermq`/`vpermpd`/`vpermd`/`vpermps`, `vpbroadcast*`, `vpmovsx*`/`vpmovzx*`, `vpsllv*`/`vpsrlv*`/`vpsravd`, `vpmovmskb`, incluindo fusão de 4 bytes com instrução seguinte e realocação `RIP`-relativa VEX);
     - **1.181 stubs** pareados (`P`) para pares consecutivos de AVX2 de 4 bytes.
   - Preservação estrita de `EFLAGS` validada por testes diferenciais executados diretamente no hardware do Xeon (`cargo test --release -p victory-loader ivybridge` — 11/11 OK).
3. **Camada 1 (`ivybridge_emu.rs`) — Emulador VEH completo com suporte a `XSTATE_AVX` (256-bit YMM):**
   - Cobre os 0,06% restantes de instruções frias + os 36 sites `UD2` de `LZCNT`/`TZCNT`, com leitura/escrita verificada de `YMM0..YMM15` via `LocateXStateFeature`/`SetXStateFeaturesMask`.
4. **Page Guards Nativos reabilitados (`VICTORY_NO_PAGE_GUARDS=0`):**
   - Com a guarda AVX2 adicionada em `crates/victory-gpu/src/safecopy.rs`, o jogo roda nativamente com page guards reais do Windows sem precisar do modo de compatibilidade do SDE.

### Comparativo Medido no Xeon E5-2650 v2 + RX 580 8 GB + 16 GB RAM

| Métrica | Intel SDE (`-hsw`) | Intel SDE (`-ivb`, Codex) | Nativo Xeon (`JOGAR-POLARIS-NATIVO-XEON.bat`, SEM SDE) |
| :--- | :---: | :---: | :---: |
| Primeiro quadro renderizado | `58,6 s` | `37,2 s` | **`10,8 s` (5,4× mais rápido)** |
| Tela de carregamento 60 FPS | ~65 s+ | ~45 s | **`15,8 s` (60,00 FPS / 16,67 ms)** |
| Menu principal interativo (60 FPS) | vários minutos | — | **`61,0 s` (60,00 FPS, `copy_up = 0,04 MB`)** |
| Memória do tradutor/emulador | ~5.000 MB (JIT SDE) | ~5.000 MB | **`17,5 MB` (slab W^X em 215 ms)** |
| Working Set RAM (até menu) | ~9,5–11,8 GB | — | **`3,57 GB` (Private `6,94 GB`)** |
| Exceções VEH até o menu | N/A (SDE) | N/A (SDE) | **`< 65.536` (zero storms, 0 crashes)** |

### 7.1. Otimizações Pós-Teste em Mundo Aberto (Sessão de 53 min)

Na primeira sessão nativa em mundo aberto (1.643 amostras, pico de **4,63 FPS reais** / `216 ms`, RAM caiu de ~30 GB para ~17 GB), a telemetria apontou 3 gargalos remanescentes em `victory-gpu`, agora resolvidos:

1. **`safecopy.rs` portado para AVX1 128-bit nativo (`VICTORY_SAFE_COPY=1`):**
   - Substitui `vpmaskmovd`/`ymm` por `vmaskmovps`/`xmm` 128-bit nativos no Ivy Bridge (mantendo `rep movsb`), validado nos 8/8 testes de estresse do `safecopy` no Xeon. Elimina ~35.000 syscalls `ReadProcessMemory`/`NtWriteVirtualMemory` por quadro e reabilita `land.rs` (que gastava `95–124 ms` em `copy_back` e `285 ms` médios em `copy_up`).
2. **Desativação do `K32EmptyWorkingSet` proativo no modo nativo (`VICTORY_NO_PROACTIVE_WS_TRIM=1`):**
   - Evita despejos de 5–6 GB da RAM ativa (`9,8 GB → 3,7 GB`) no pagefile em HD 5400 RPM (que causavam picos de `65.800 page faults/s` e travadas de `600–927 ms` no `copy_up`), preservando o trim reativo em caso de `E_OUTOFMEMORY`.
3. **Polaris Compute Frame Generation 2x + CAS habilitados em 2 planos (Series S):**
   - [polaris_fg.rs](crates/victory-gpu/src/polaris_fg.rs) + [host.rs](crates/victory-gpu/src/host.rs) agora executam Optical Flow + CAS estritamente no plano de cena 3D (sem HUD) e compõem o plano de interface 1080p nativo via `Composer` em todos os quadros reais e interpolados.


