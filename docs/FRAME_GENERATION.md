# FRAME_GENERATION — Polaris Compute Frame Generation (RX 580)

Implementado nativamente em `D:\victory-polaris\polaris-engine\crates\victory-gpu\src\polaris_fg.rs`, sem dependência de Windows HAGS, NVIDIA Streamline ou Tensor Cores.

## Arquitetura do Pipeline (`cs_5_0` nativo Wave64, Assíncrono)
1. **Captura ping-pong (`hist[0..1]`)**: captura a cena limpa (antes do painel F3/F1) diretamente do swapchain/cena em `DEFAULT` heap.
2. **Pass 1 (`cs_luma_pyramid`)**: reduz `prev` e `curr` para `1/4` da resolução (`320x180` em 720p), calculando luminância perceptual, gradiente de bordas e máscara estática de HUD/legendas.
3. **Pass 2 (`cs_optical_flow`)**: block-matching hierárquico em blocos `8x8` (`160x90` em 720p) com busca grossa `[-4, +4]` (passo 2) + refinamento `+-1` + interpolação parabólica sub-pixel, gerando `mv_uv`, `confidence` (detecção de corte de cena/desoclusão) e flag de HUD.
4. **Pass 3 (`cs_synthesize` + CAS fundido)**:
   - Sintetiza cada sub-quadro intermediário em `alpha = k / N` (`k = 1..N-1`) via **warp bidirecional compensado por movimento** (`prev(uv - alpha*mv)` e `curr(uv + (1-alpha)*mv)`).
   - **Nunca duplica quadros**: pixels com consistência fotométrica alta usam warp bidirecional; desoclusões usam mistura ponderada por `alpha`; cortes de cena (`conf < 0.08`) fazem fallback limpo para `curr`; pixels estáticos de HUD/legendas são preservados nítidos.
   - Aplica **CAS (Contrast Adaptive Sharpening)** fundido na mesma escrita UAV.
5. **Submissão Assíncrona & Pacing**:
   - Anel de até `8` `HostList`s reciclados por fence (`Host::finished_flight()`) submetidos via **`host.execute_own()`** (não-bloqueante), evitando drenar a fila da GPU na thread de `Present`.
   - Swapchain de 3 buffers com `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` e timer de alta resolução (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`, pacing limitado a `<= 16 ms` por sub-quadro).

## Resultados Medidos na RX 580 (15 min contínuos — `polaris_v3_15min_stability`)
- **Modo**: `VICTORY_POLARIS_FG=adaptive` (operando em `4x`), `VICTORY_POLARIS_CAS=0.6`, `854x480 -> 1280x720`.
- **Rendered FPS**: **`3.68`** (pico `6.99`, `1% Low = 3.28`).
- **Generated FPS**: **`11.03`**.
- **Presented FPS**: **`14.70`** (picos ~`28 FPS`, final estável `17.12 FPS`).
- **Custo de FG (`fg_cost_ms`)**: **`1.107 ms`** (`gpu_wait = 1.12 ms`).
- **Latência estimada (`est_latency_ms`)**: **`491.7 ms`**.
