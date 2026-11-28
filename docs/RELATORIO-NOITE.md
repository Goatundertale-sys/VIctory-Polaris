# RelatÃƒÆ’Ã‚Â³rio final ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â RX 580 2048SP / tela preta (26/11/2026)

## Resultado principal

Consegui **imagem 3D no mundo, sem crash e sem `amdxc64.dll`, `device removed`, `panic` ou `E_OUTOFMEMORY`** em runs de ~4 minutos, com o fork `gtxfallback-instr` instrumentado (nada foi promovido para `src`).

**Melhor launcher:** `scripts/melhor-rx580-coolfix-seh.cmd` (cÃƒÆ’Ã‚Â³pia de `C:\Games\VItoriaBr\run-mesh580-coolfix-seh.cmd`).
- Build: `target-mesh580-instr\diag\victory.exe`
- Config: `victory-mesh580.toml`, cache isolada `victory-data\cache-mesh580-coolfix-seh`
- Agility SDK 1.620.2 (`D3D12Core.dll` no diretÃƒÆ’Ã‚Â³rio do exe, exports `D3D12SDKVersion=620`)
- `VICTORY_MESH_COMPUTE=1`, `VICTORY_MESH_WAVE64_DAG=0`, `VICTORY_MESH_INDIRECT=1`, `VICTORY_PIPELINE_WORKERS=1`
- Patch portado do `cool_fox` em `victory-shader/src/resource.rs`: `Tracer::descriptor` recebe `Site` e inclui o guard EXEC do bloco entre os valores conhecidos. **Este patch ÃƒÆ’Ã‚Â© a causa do ganho** (A/B abaixo).
- Guard SEH portado de `DexNom/VIctory#23`: `victory-gpu/build.rs` + `src/pipeline/seh_guard.c` + `make.rs`/`library.rs`, com `bad_shaders.txt` no diretÃƒÆ’Ã‚Â³rio `pipelines` do cache.

EvidÃƒÆ’Ã‚Âªncia visual interna: `logs\capture-mesh580-coolfix-seh\frame-2162.png` e seguintes ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â personagem, carro, prÃƒÆ’Ã‚Â©dios e interface renderizados; `AVG=37,6 BLACK=0,0% DISTINCT_16=27`. `COUNT=0` para `amdxc|device removed|panic|E_OUTOFMEMORY`.

**Ressalva importante do teste manual:** ao executar na janela, o usuÃƒÆ’Ã‚Â¡rio viu ÃƒÆ’Ã‚Â¡udio e menus normais, mas o mundo 3D preto com a UI por cima, enquanto as capturas internas mostravam a cena. Isso indica que o problema restante estÃƒÆ’Ã‚Â¡ no caminho de **present/composiÃƒÆ’Ã‚Â§ÃƒÆ’Ã‚Â£o dos planos**, nÃƒÆ’Ã‚Â£o no fallback 3D. Um compositor de dois planos (RetailPlane a 72 bytes) foi portado do `cool_fox` para `victory-gpu/src/compose.rs`, `host.rs::present_planes` e `queue.rs`; compila e roda sem erro, mas o caminho de dois planos ainda nÃƒÆ’Ã‚Â£o foi confirmado ativo em execuÃƒÆ’Ã‚Â§ÃƒÆ’Ã‚Â£o (log de diagnÃƒÆ’Ã‚Â³stico adicionado e em teste).

## A/Bs da noite

| Teste | Resultado |
|---|---|
| EstÃƒÆ’Ã‚Â¡vel original (`run.cmd`) | preto; SHA `4A0DÃƒÂ¢Ã¢â€šÂ¬Ã‚Â¦3A57` intacto |
| EstÃƒÆ’Ã‚Â¡vel + Agility 1.620 (cÃƒÆ’Ã‚Â³pia isolada) | preto, 0 erros ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â Agility sozinho nÃƒÆ’Ã‚Â£o resolve |
| `cool_fox` puro (sem fallback) | sem mesh shaders ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ mundo indisponÃƒÆ’Ã‚Â­vel; 19 GB RAM; 0 erros |
| wave64-dag + Agility | crash em `amdxc64.dll+0xdaa6f9` |
| wave64-dag + guard SEH | 4 AVs do compilador AMD **contidos**, 0 `unhandled exception`, 0 device removal; jogo terminou por watchdog, nÃƒÆ’Ã‚Â£o por crash |
| wave32 + cache velha | mundo preto |
| wave32 + cache nova, **sem** patch do `cool_fox` | mundo preto (`AVG=0,0 BLACK=100%`) ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â prova que nÃƒÆ’Ã‚Â£o foi sÃƒÆ’Ã‚Â³ o cache |
| wave32 + cache nova, **com** patch | **mundo visÃƒÆ’Ã‚Â­vel**, 0 erros |
| mesmo melhor config + guard SEH | mundo visÃƒÆ’Ã‚Â­vel, 0 erros, nenhuma falha capturada |
| `--console series-s` no melhor config | intro preta, jogo saiu cedo ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ **nÃƒÆ’Ã‚Â£o usar nesta mÃƒÆ’Ã‚Â¡quina** |
| `VICTORY_PIPELINE_WORKERS` padrÃƒÆ’Ã‚Â£o (multi) | mundo visÃƒÆ’Ã‚Â­vel no inÃƒÆ’Ã‚Â­cio, depois quadros escuros; 1 worker ÃƒÆ’Ã‚Â© mais estÃƒÆ’Ã‚Â¡vel |
| `VICTORY_MESH_INDIRECT=0` | mundo visÃƒÆ’Ã‚Â­vel mas mais escuro (`AVG=18,2`); manter `=1` |
| run longo (10 min, cache quente) | atingiu o mundo, depois `DXGI_ERROR_DEVICE_REMOVED 0x887A0006` por comando invÃƒÆ’Ã‚Â¡lido; pico **23,5 GB** de memÃƒÆ’Ã‚Â³ria privada (perto dos 24 GB da mÃƒÆ’Ã‚Â¡quina) |
| pular 34 hashes compute do lote que precedeu o device removal | sobreviveu 4 min com mundo visÃƒÆ’Ã‚Â­vel, mas mais escuro; em 10 min falhou com `command list did not close (0x80004005)` |
| debug layer + GBV com input | sobreviveu 5,5 min, mas ficou nos menus e nÃƒÆ’Ã‚Â£o nomeou o comando invÃƒÆ’Ã‚Â¡lido |

## Recusas de traduÃƒÆ’Ã‚Â§ÃƒÆ’Ã‚Â£o que restam

- `82a2ad6d07417d36` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â `a lane mask read as data`
- `2da4beb386509b77` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â `a descriptor neither loaded nor built` (`CS_AlphTransmissionPrefilterMip`)
- `39f0e9aeb156a61c` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â `a descriptor chosen by control flow`
- `98bd9f9ae5f9c7e3` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â `barycentrics read directly`

`Marvisak#293` mostra que `a descriptor neither loaded nor built` ÃƒÆ’Ã‚Â© a segunda maior causa de draws perdidos (~462/frame, 8 shaders). O PR `#307` resolve 298ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢3 no corpus, mas ÃƒÆ’Ã‚Â© uma mudanÃƒÆ’Ã‚Â§a grande (novos `Source::Select/Fetched/Lanes`, `Waterfall`, assinatura de `heap_handle`) e nÃƒÆ’Ã‚Â£o foi portado por completo.

## Pesquisa

- `Marvisak/VIctory#1281` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â wave_size=64 para todo compute/mesh wave64 evita TDR; confirma wave64 como eixo.
- `Marvisak/VIctory#71` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â 77 PSOs compute recusados sÃƒÆ’Ã‚Â£o os wave64; drops deixam dados de culling/indirect zerados ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢ mundo preto.
- `Marvisak/VIctory#293`, `#314`, `#748`, `#743` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â ranked de draws perdidos por motivo; o `2da4bebÃƒÂ¢Ã¢â€šÂ¬Ã‚Â¦` ÃƒÆ’Ã‚Â© problema conhecido e frequente.
- `Marvisak/VIctory#307` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â correÃƒÆ’Ã‚Â§ÃƒÆ’Ã‚Â£o de descriptor/waterfall (298ÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢3); candidato a portar.
- `Marvisak/VIctory#728` (branch `Wasler/fix/shader-top5`) ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â 64-bit atomics, SMEM descriptor reads, spilled lane masks, waterfall copies; +657 PSOs.
- `#1410` (RX 5700, RDNA1) + PR `#961` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â fallback meshÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢compute; RX 470 e GTX 1070 Ti renderizaram geometria.
- `klbf-lab-beta#2` (RX 6900 XT + Agility 614) ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â prologue escuro com `lane mask holding lanes elsewhere` e `descriptor read only as data`.
- `fxceless#145`, `Marvisak#2517`, `avatarmanz#44`, `DexNom#23` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â AV `read 0x8` dentro de `amdxc64.dll` ao criar PSO ÃƒÆ’Ã‚Â© bug do compilador AMD, nÃƒÆ’Ã‚Â£o concorrÃƒÆ’Ã‚Âªncia; SEH + `bad_shaders.txt` contÃƒÆ’Ã‚Â©m o dano.
- `xcl#303` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â **RX 580 2048SP, mesmo driver `31.0.21925.1001`** ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â bytecode console nÃƒÆ’Ã‚Â£o traduzido derruba `amdxc64.dll`; bloquear esse bytecode eliminou crashes.
- `fxceless#317` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â `dx.op.annotateHandle` reaproveitado entre blocos derruba compilador AMD; `Effect::Lanes` curou 1000/1000 PSOs em RX 9070.
- `cool_fox#11` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â heap de views limitado a 1.000.000 (tÃƒÆ’Ã‚Â­tulo pede 1.245.184) e breakpoint no image DLL.
- `Landonh1/victory-rx5700xt-compat` ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â fallback software para AMD sem mesh shaders (design/census).
- **VideoCardz (26/11)** ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Â outro dev rodou GTA VI em RX 580 **8 GB**, i5-9600K, 32 GB, **Windows 10**, **Series S**, ~1 fps, com branch privado de VIctory e fallback meshÃƒÂ¢Ã¢â‚¬Â Ã¢â‚¬â„¢compute; branch nÃƒÆ’Ã‚Â£o pÃƒÆ’Ã‚Âºblico. DiferenÃƒÆ’Ã‚Â§as de hardware/SO explicam por que Series S nÃƒÆ’Ã‚Â£o funcionou aqui.

## LimitaÃƒÆ’Ã‚Â§ÃƒÆ’Ã‚Âµes / estado

- Nada foi promovido para `src`; `run.cmd` e `JOGAR.cmd` intactos; nenhum commit/push nos forks do jogo.
- `target\release\victory.exe` permanece `4A0D1E092F2320245D2EC4BC2B1227ABBAE21D1A94D1C5EEA527CB80A13A3A57`.
- Snapshot com 5+ arquivos novos ainda nÃƒÆ’Ã‚Â£o commitados (sem PAT novo para push).
- Aberto: confirmar se o `present` recebe 2 planos nesta mÃƒÆ’Ã‚Â¡quina; eliminar as recusas restantes; reduzir pico de ~23,5 GB; evitar device removal em sessÃƒÆ’Ã‚Âµes longas.

## Dado adicional (usuÃƒÂ¡rio, 26/11)

Outro teste reportado: GTA VI em RX 580 **8 GB**, sem mesh shaders, **todo prÃƒÂ©dio emulado em compute**, 24 min sem crash; primeiros 5 s em velocidade real, depois ~30x mais lento. Isso reforÃƒÂ§a que o caminho ÃƒÂ© correto e que o `device removal` nas nossas sessÃƒÂµes longas estÃƒÂ¡ ligado ÃƒÂ  diferenÃƒÂ§a de hardware (24 GB RAM / **8 GB VRAM** aqui vs 32 GB / 8 GB no relato (o `AdapterRAM` do WMI reportou 4 GB por erro de leitura; corrigido pelo usuÃƒÂ¡rio)), nÃƒÂ£o necessariamente a um erro de cÃƒÂ³digo.

## Tentativas finais (26/11, tarde)

- **Contador de planos do present:** sempre `planes=1 count=1`; o compositor de dois planos portado do `cool_fox` compila e roda, mas nunca Ã© ativado nesta mÃ¡quina. Portanto a janela preta nÃ£o vinha de um segundo plano ignorado.
- **Luz ambiente do mangrove/Belobug** (`ambient.rs`, `resolves_light` em `pipeline.rs`, hook em `draw.rs::dispatch`) foi portada e compilada. No teste com cache nova, o passe **nÃ£o chegou a disparar** (nenhum log `ambient light`), entÃ£o nÃ£o explica/muda o mundo escuro neste dump. O mundo apareceu claro nos primeiros frames do mundo e depois escureceu de novo (`AVG=123 ? 0,2`).
- ConclusÃ£o atual: o fallback 3D funciona, mas a estabilidade da imagem no mundo ainda Ã© intermitente; as causas provÃ¡veis restantes sÃ£o as recusas `39f0e9aeb156a61c`/`2da4beb386509b77` e a diferenÃ§a de RAM/branch privado em relaÃ§Ã£o aos relatos de 24 min sem crash.


## Pacote do amigo (RX 550) — 26/11 (noite)

Analisei `cool_fox-amd-universal2.zip`:
- continha `victory.exe` release (SHA `4560D158...`), Agility 620, `rodar_universal.bat`, `settings.xml`.
- O binário release **ignora `VICTORY_KEYS`** e ficou preso nos menus (30 fps) mesmo com as teclas configuradas; as variáveis dele (`VICTORY_LATE_WAIT`, `VICTORY_WIDE_BACK`, `VICTORY_CARD_BUFFERS`, `VICTORY_WAIT_RESIDENT`, `VICTORY_KEEP_FREED`, `VICTORY_STAGING_MAX_MB`, `VICTORY_PIPELINE_WAIT_MS`) não existem no nosso fork.
- A parte útil foi o **`settings.xml`** (1280x720, baixa qualidade, sem RT/shadows/volumetrics, LOD baixo). Apliquei esse XML em `victory-data\data\7952987A\storage\settings\settings.xml` e rodei o **nosso build instrumentado** com `VICTORY_SNAPSHOT_POOL_MIB=16`.
- Resultado: mundo em 3D visível (`frame-1662 AVG=57,2 BLACK=0,0% DISTINCT_16=20`), personagem/carro/prédios renderizados, `COUNT=0` para `amdxc|device removed|panic|E_OUTOFMEMORY`.
- Novo melhor launcher salvo: `scripts/melhor-rx580-amigo.cmd` (usa o settings.xml do amigo + cache `cache-mesh580-amigo`).

## Execução do usuário (27/11, 00:06–00:07 UTC)

Você executou `C:\Games\VItoriaBr\rodar_universal.bat` (copiado do ZIP), que chama `C:\Games\VItoriaBr\victory.exe` — **o binário release do amigo** (SHA `4560D158...`, copiado para a raiz às 20:59), não o `run.cmd`/build estável.

Análise do `log_completo.txt` (1,83 MB):
- O binário do amigo **tem fallback mesh?compute** e renders 3D: a captura da janela (`logs/screen-estavel-agora.png`) mostra céu, solo e objetos flutuantes, com ~1 fps e ~3.800 draws/frame.
- Porém houve **349 PSOs de fallback mesh recusados** com `0x80070057` — por isso a cena está esparsa (faltam prédios/personagens).
- Também 75 avisos de texturas alteradas após upload sem aviso.
- O processo **terminou com OOM**: `memory allocation of 12600000 bytes failed`.
- O `settings.xml` do amigo está aplicado em `victory-data\data\7952987A\storage\settings\settings.xml` (SHA `6E55BD74...`) e é lido tanto pelo binário dele quanto pelo nosso build instrumentado.

Conclusão: o 3D apareceu de fato, mas com o binário do amigo a cena fica incompleta e o processo morre por memória. O nosso build instrumentado com o mesmo `settings.xml` (`scripts/melhor-rx580-amigo.cmd`) já mostrou mundo mais completo (`AVG=57,2 BLACK=0,0%`, 0 erros) e é a melhor baseDX12.

### Variante B de settings (revertida)

Testei `lodScale=0.7`, `grassLod=0.5`, `texLodScale_Mat_High=0.5`, `desiredFPS=30` com o nosso build instrumentado (`run-mesh580-amigo-v2.cmd`). O log final mostra que **chegou ao mundo com 3D** (`frame-2011 AVG=37,3 BLACK=0,0%`), `0` erros e `0` PSOs recusados, mas os frames seguintes escureceram (`BLACK` 65–84%). A captura da janela no início ainda estava nos menus, o que levou ao kill antes da hora. O binário do amigo com essas variáveis também continuou com 234 PSOs recusados e OOM (~50 GB). **Revertido** para o `settings.xml` baseline (SHA `6E55BD74...`), que produziu 3D mais estável (`AVG=57,2`).

### Causa dos 349 PSOs recusados no bin�rio do amigo

Todos os `mesh fallback graphics PSO refused` do `log_completo.txt` trazem `FillMode: D3D12_FILL_MODE(3)` (349/349) e 325 trazem `CullMode: D3D12_CULL_MODE(3)` � valores de enum inv�lidos para D3D12 (FillMode v�lido: 0/1/2; CullMode: 0/1/2). O bin�rio do amigo n�o converte o estado de rasteriza��o do console; o nosso build instrumentado j� faz essa convers�o e por isso registrou **0 PSOs recusados** com o mesmo cen�rio. O `rodar_melhorado.cmd` usa o nosso build com o `settings.xml` do amigo e foi salvo em `scripts/`.

### Log completo da execu��o do usu�rio (modo log 2)

`log_completo.txt` (3,24 MB): 346 PSOs recusados (`FillMode(3)`/`CullMode(3)`), apenas 3 avisos de textura, **0** `device removed`, **0** `amdxc`, **0** OOM. O encerramento foi um crash do pr�prio t�tulo: `0xC0000005` em `victory-image-...+0x164a298` (read `0x2c`), stack `+0x35f08f0 ? +0x256fbdf ? +0x221c29c ? +0x2215eca`. Esse padr�o corresponde ao issue `xcl-dev/xcl#846` (crash determin�stico do t�tulo ap�s o first-boot). Portanto o bin�rio do amigo n�o caiu mais por mem�ria nem pelo driver AMD, mas ainda esbarra num bug interno do jogo e nos 346 PSOs inv�lidos. Nosso build instrumentado (0 PSOs recusados) permanece a melhor base.

### Experimento proxy d3d12.dll (desativado)

Criei um proxy `d3d12.dll` para corrigir `FillMode(3)`/`CullMode(3)` antes do D3D12 e um proxy `d3d11on12.dll` para a ordinal 101 que o Agility 1.620 pede no Windows 11 26200. O proxy resolveu o erro "Ordinal Not Found" e chegou a mostrar mais geometria (cidade iluminada), mas **n�o eliminou os PSOs recusados** (~236�248) nem o OOM (~46 GB); vers�es com hook de `QueryInterface` travaram/crasharam o D3D12Core. Tudo foi desativado (`.disabled`) e os fontes ficaram em `C:\Games\VItoriaBr\D3D12\proxy-src`. O `rodar_universal.bat` original continua sendo a forma de iniciar.


### Avancos mantidos (restaurados em 27/11)

Apos reavaliacao, os avancos de memoria/estabilidade foram mantidos. `rodar_universal.bat` volta ao SHA `8D271D8A...` com quatro flags: `CARD_BUFFERS=1`, `CARD_BUFFERS_MB=1024`, `TEXTURE_KEEP=0`, `TEXTURE_BUDGET_MB=1024`. Resultado: ~21 GB (antes ~85 GB), 0 OOM, 3D presente, ~1-2 fps. Pagefile fixo 48-80 GB. Snapshot em `rodar_universal-MELHOR-ESTAVEL.cmd` e `MELHOR-ESTAVEL.txt`. As telas/opcoes do CMD seguem identicas ao original.
