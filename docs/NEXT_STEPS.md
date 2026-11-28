# NEXT_STEPS — VICTORY Polaris (RX 580 2048SP)

## Como jogar agora (1 clique em `C:\Games\VItoriaBr`)
1. Execute `C:\Games\VItoriaBr\rodar_polaris_rx580.bat` e pressione **Enter** para o perfil **`[1] Polaris Adaptativo (Recomendado)`** (`854x480 -> 720p + CAS 0.60 + Frame Gen Adaptive`, validado por 15+ min contínuos com `0` crashes).
2. Perfis alternativos no mesmo menu:
   - **`[2]`**: `640x360 -> 720p + CAS 0.60 + FG 4x` (menor carga de pixel).
   - **`[3]`**: `854x480 -> 720p + CAS 0.60 + FG 2x` (menor latência / menos interpolação).
   - **`[4]`**: `854x480 -> 720p + CAS 0.50` sem Frame Generation (renderizado puro).
   - **`[6]`**: Pré-aquecer `DxCache` (`victory-polaris.exe warm --used --jobs 12`).
   - **`[7]`**: Recompilar motor Polaris em `D:\victory-polaris` e atualizar `C:\Games\VItoriaBr\victory-polaris.exe`.

## Próxima fronteira de engenharia para alcançar `>= 30` Presented FPS sustentados
Para subir de `3.68` Rendered FPS (`14.70` Presented FPS com FG `4x`) para **`>= 8.0` Rendered FPS (`>= 32` Presented FPS sustentados)**:
1. **Batching adiado de `mesh_compute_draw` (draws diretos `DispatchMesh` em `draw.rs`)**:
   - O `mesh_compute_indirect` já foi agrupado em lotes no buffer de `64 MiB`, mas os draws diretos `mesh_compute_draw` ainda executam `Dispatch -> Barrier(UAV->SRV) -> DrawInstanced -> Barrier(SRV->UAV)` individualmente, drenando o pipeline GCN4 da RX 580 e mantendo `gpu_busy = 189.5 ms`.
   - Acumular `PendingMeshRaster` consecutivos em `draw::State` dentro de fatias do buffer de `64 MiB` e descarregar todos os compute -> **1 barreira** -> todos os raster -> **1 barreira** ao trocar estado gráfico é o maior ganho restante de GPU (`2x–3x` em `gpu_busy`).
2. **Cache de descritores estáticos em `descriptor::sync`**:
   - Reduzir o restante de `cpu_submit` (`61.45 ms`) e `copy_up` (`24.45 ms`) para `< 25 ms` totais.
