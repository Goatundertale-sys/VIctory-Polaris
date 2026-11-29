@echo off
setlocal EnableExtensions
title Victory Polaris RX 580 - Intel SDE (Xeon E5-2650 v2 + RX 580 8GB + 16GB RAM)

set "ROOT=%~dp0"
set "SDE_EXE=C:\Users\Admin\Documents\Codex\2026-11-23\e-gta6-xbox-v1-0-2\work\intel-sde\sde-external-10.13.1-2026-07-28-win\sde.exe"
set "GAMEDIR=E:\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "GAME_EXE=%GAMEDIR%\game_scarlett_master.exe"
set "POLARIS_EXE=%ROOT%target\release\victory.exe"
set "VICTORY_CONFIG=%ROOT%victory-polaris.toml"
set "LOG_FILE=%ROOT%log_polaris_sde.txt"

if not exist "E:\victory-polaris-data\cache" mkdir "E:\victory-polaris-data\cache" >nul 2>&1
if not exist "E:\victory-polaris-data\data" mkdir "E:\victory-polaris-data\data" >nul 2>&1

if not exist "%SDE_EXE%" (
    echo [ERRO] Intel SDE nao encontrado em: "%SDE_EXE%"
    exit /b 1
)
if not exist "%GAME_EXE%" (
    echo [ERRO] Jogo nao encontrado em: "%GAME_EXE%"
    exit /b 1
)
if not exist "%POLARIS_EXE%" (
    echo [ERRO] Executavel Polaris nao encontrado em: "%POLARIS_EXE%"
    exit /b 1
)
if not exist "%VICTORY_CONFIG%" (
    echo [ERRO] Configuracao nao encontrada em: "%VICTORY_CONFIG%"
    exit /b 1
)

rem === Modo de verificacao rapida (--check) ===
if /I "%~1"=="--check" (
    echo [CHECK] OK - Todos os arquivos encontrados:
    echo   SDE:    %SDE_EXE%
    echo   Engine: %POLARIS_EXE%
    echo   Game:   %GAME_EXE%
    echo   Config: %VICTORY_CONFIG%
    echo   Flags SDE: VICTORY_NO_PAGE_GUARDS=1 VICTORY_SAFE_COPY=0 VICTORY_SOFT_VIEWS=0 VICTORY_INPLACE=0 VICTORY_WATCHDOG_SECS=300
    exit /b 0
)

rem === Modo de pre-aquecimento direto (--warm) ===
if /I "%~1"=="--warm" (
    goto :do_warm
)

echo ============================================================================
echo   VICTORY POLARIS EDITION - AMD Radeon RX 580 + Intel SDE (Xeon sem AVX2)
echo   Wave64 + VMC2 Mesh Compute + Ambient Indoor + CAS + Polaris Frame Gen
echo ============================================================================
echo.
echo Escolha o perfil Polaris para RX 580:
echo   [1] Series S 1080p UI Nativa + 540p-^>1080p + FG 2x (Recomendado - Otimizado 16GB)
echo   [2] Series S 1080p UI Nativa + 720p-^>1080p + FG 2x (Padrao S)
echo   [3] Series S 1080p UI Nativa + 540p-^>1080p (Sem FG)
echo   [4] Series S 1080p UI Nativa + 540p-^>1080p + FG 2x + INPLACE=1 (Teste RAM Direta)
echo   [5] Series X 1080p UI + 540p-^>1080p + FG 2x
echo   [6] Series X 1080p 100%% Nativo (1920x1080 -^> 1080p + FG 2x)
echo   [7] Pre-aquecer Cache de PSOs nativamente (FORA do SDE)
echo.

set "PRESET=1"
if not "%~1"=="" (
    set "PRESET=%~1"
) else (
    set /p "PRESET=Escolha [1-7, Enter para 1]: "
)

set "CONSOLE=series-s"
set "VICTORY_POLARIS_OUTPUT="
set "VICTORY_POLARIS_SCENE="
set "VICTORY_SERIES_S_TEMPORAL=1"
set "VICTORY_SERIES_S_SCALE=0.5"
set "VICTORY_POLARIS_CAS=0.60"
set "VICTORY_POLARIS_FG=2x"
set "VICTORY_POLARIS_CADENCE=1"
set "VICTORY_MIP_BIAS=0.75"
set "VICTORY_INPLACE=0"
set "VICTORY_INPLACE_MB=1024"

if "%PRESET%"=="2" (
    set "CONSOLE=series-s"
    set "VICTORY_POLARIS_OUTPUT="
    set "VICTORY_POLARIS_SCENE="
    set "VICTORY_SERIES_S_TEMPORAL=1"
    set "VICTORY_SERIES_S_SCALE="
    set "VICTORY_POLARIS_CAS=0.55"
    set "VICTORY_POLARIS_FG=2x"
    set "VICTORY_POLARIS_CADENCE=1"
    set "VICTORY_MIP_BIAS=0.75"
    set "VICTORY_INPLACE=0"
)
if "%PRESET%"=="3" (
    set "CONSOLE=series-s"
    set "VICTORY_POLARIS_OUTPUT="
    set "VICTORY_POLARIS_SCENE="
    set "VICTORY_SERIES_S_TEMPORAL=1"
    set "VICTORY_SERIES_S_SCALE=0.5"
    set "VICTORY_POLARIS_CAS=0.55"
    set "VICTORY_POLARIS_FG=off"
    set "VICTORY_POLARIS_CADENCE=1"
    set "VICTORY_MIP_BIAS=0.75"
    set "VICTORY_INPLACE=0"
)
if "%PRESET%"=="4" (
    set "CONSOLE=series-s"
    set "VICTORY_POLARIS_OUTPUT="
    set "VICTORY_POLARIS_SCENE="
    set "VICTORY_SERIES_S_TEMPORAL=1"
    set "VICTORY_SERIES_S_SCALE=0.5"
    set "VICTORY_POLARIS_CAS=0.60"
    set "VICTORY_POLARIS_FG=2x"
    set "VICTORY_POLARIS_CADENCE=1"
    set "VICTORY_MIP_BIAS=0.75"
    set "VICTORY_INPLACE=1"
    set "VICTORY_INPLACE_MB=1024"
)
if "%PRESET%"=="5" (
    set "CONSOLE=series-x"
    set "VICTORY_SERIES_S_TEMPORAL=0"
    set "VICTORY_SERIES_S_SCALE="
    set "VICTORY_POLARIS_OUTPUT=1920x1080"
    set "VICTORY_POLARIS_SCENE=960x540"
    set "VICTORY_POLARIS_CAS=0.60"
    set "VICTORY_POLARIS_FG=2x"
    set "VICTORY_POLARIS_CADENCE=1"
    set "VICTORY_MIP_BIAS=0.75"
    set "VICTORY_INPLACE=0"
)
if "%PRESET%"=="6" (
    set "CONSOLE=series-x"
    set "VICTORY_SERIES_S_TEMPORAL=0"
    set "VICTORY_SERIES_S_SCALE="
    set "VICTORY_POLARIS_OUTPUT=1920x1080"
    set "VICTORY_POLARIS_SCENE=1920x1080"
    set "VICTORY_POLARIS_CAS=0.35"
    set "VICTORY_POLARIS_FG=2x"
    set "VICTORY_POLARIS_CADENCE=1"
    set "VICTORY_MIP_BIAS=0.5"
    set "VICTORY_INPLACE=0"
)
if "%PRESET%"=="7" goto :do_warm

rem === Modo de exibicao 16:9 correto (evita janela esticada/torta) ===
set "FS_CHOICE=S"
if "%~1"=="" (
    set /p "FS_CHOICE=Tela cheia sem bordas 16:9? [S/n, Enter para Sim]: "
)
if /I "%FS_CHOICE%"=="N" (
    set "VICTORY_FULLSCREEN=0"
    if defined VICTORY_POLARIS_OUTPUT (
        set "VICTORY_WINDOW_MAX=%VICTORY_POLARIS_OUTPUT%"
    ) else (
        set "VICTORY_WINDOW_MAX=1920x1080"
    )
) else (
    set "VICTORY_FULLSCREEN=1"
)

rem === Protecoes OBRIGATORIAS para Intel SDE (evita crash inconsistent instrumentation e watchdog de 30s) ===
set "VICTORY_NO_PAGE_GUARDS=1"
set "VICTORY_SAFE_COPY=0"
set "VICTORY_SOFT_VIEWS=0"
set "VICTORY_FAULT_UNLOCKED=0"
set "VICTORY_COPY_BESIDE=0"
set "VICTORY_STORE_BESIDE=0"
set "VICTORY_WATCHDOG_SECS=300"
set "VICTORY_SDE_STATIC_POLL=8"
set "VICTORY_SDE_STATIC_MAX=32"

rem === Configuracoes validadas Polaris RX 580 ajustadas para 16 GB RAM + 8 GB VRAM ===
set "VICTORY_LOG=warn,victory_gpu::polaris_fg=info"
set "VICTORY_PANEL=1"
set "VICTORY_TELEMETRY_CSV=%ROOT%polaris_telemetry.csv"
set "VICTORY_FRAME_INTERVAL_MS=16.667"
set "VICTORY_THIN=1"
set "VICTORY_ASYNC_SUBMIT=1"
set "VICTORY_PLACED_ORDER=0"
set "VICTORY_JOIN_PARTS=1"
set "VICTORY_RELAY=2"
set "VICTORY_RELAY_COPY=1"
set "VICTORY_WIDE_BACK=1"
set "VICTORY_CARD_REHASH_RUNS=1"
set "VICTORY_JOIN_COPIES=1"
set "VICTORY_CARD_STEPS=2"
set "VICTORY_CARD_AWAKE=1"
set "VICTORY_INDIRECT_WINDOW=1"
set "VICTORY_INDIRECT_BATCH=2"
set "VICTORY_INDIRECT_MERGE=1"
set "VICTORY_UPLOAD_AHEAD=1"
set "VICTORY_SHOW_AFTER=1"
set "VICTORY_MAP_THREADS=1"
set "VICTORY_TEXSPK_PASS_MS=8"
set "VICTORY_PASSES_HOT=1"
set "VICTORY_HELPER_PRIORITY=1"
set "VICTORY_WC_NO_BACK=1"
set "VICTORY_WC_NO_BACK_MIN_KB=1024"
set "VICTORY_BUFFERS_AHEAD=0"
set "VICTORY_WINDOW_KB=256"
set "VICTORY_WINDOW_TAILS=1"
set "VICTORY_MEMORY_CARD_MB=512"
set "VICTORY_BVH_BUILDER=0"
set "VICTORY_WAIT_RESIDENT=0"
set "VICTORY_KEEP_FREED=0"
set "VICTORY_STAGING_MAX_MB=32"
set "VICTORY_CARD_BUFFERS=1"
set "VICTORY_CARD_BUFFERS_MIN_KB=256"
set "VICTORY_CARD_BUFFERS_MB=1024"
set "VICTORY_CARD_WINDOWS_MB=512"
set "VICTORY_TEXTURE_POOL=1"
set "VICTORY_TEXTURE_KEEP=0"
set "VICTORY_TEXTURE_BUDGET_MB=2048"
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=256"
set "VICTORY_TEXTURE_ROOM_PERCENT=94"
set "VICTORY_ALLOCATOR_TRIM=1"
set "VICTORY_ALLOCATOR_TRIM_S=5"
set "VICTORY_LIST_POOL_MAX=32"
set "VICTORY_LIST_POOL_IDLE_S=5"
set "VICTORY_FRESH_OPEN=0"
set "VICTORY_RIPE_BLOCKS=0"
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_TEXTURE_CATCHUP=0"
set "VICTORY_TEXTURE_STAGE_MS=24"
set "VICTORY_LEVELS_ON_DEMAND=0"
set "VICTORY_PRELUDE_UPLOADS=1"
set "VICTORY_SHOW_NEW_LATER=1"
set "VICTORY_POOL_SMALL=0"
set "VICTORY_TABLED_REREAD=1"
set "VICTORY_QUEUE_HOST_TEXTURES=0"
set "VICTORY_HEAP_SYNC_FIRST=1"
set "VICTORY_SPANS_QUICK=1"
set "VICTORY_SYNC_FINE=1"
set "VICTORY_HEAP_SYNC_AT_SUBMIT=1"
set "VICTORY_PORT_CONSTANTS=0"
set "VICTORY_AMBIENT=1.0"
set "VICTORY_AMBIENT_ONCE=1"
set "VICTORY_AMBIENT_FLOOR=0.055"
set "VICTORY_AMBIENT_SHADE=0.5,0.6"
set "VICTORY_AMBIENT_AIR=1.0"
set "VICTORY_AMBIENT_SPECULAR=1,0.2"
set "VICTORY_WATER_LIGHT=0"
set "VICTORY_EARLY_DEPTH=1"
set "VICTORY_LEAVE_OUT=02384a60fda6f2d0,731a39171b568298"
set "VICTORY_PIPELINE_BOOK=0"
set "VICTORY_PIPELINE_WORKERS=2"
set "VICTORY_PIPELINE_WAIT_MS=5"
set "VICTORY_SCREEN_WAIT_MS=50"

echo.
echo [INFO] Iniciando GTA VI Polaris RX 580 via Intel SDE (-hsw)...
echo        Console=%CONSOLE% ^| Output=%VICTORY_POLARIS_OUTPUT% ^| Scene=%VICTORY_POLARIS_SCENE% ^| CAS=%VICTORY_POLARIS_CAS% ^| FG=%VICTORY_POLARIS_FG%
echo        SDE Safe Mode: NO_PAGE_GUARDS=1 ^| INPLACE=%VICTORY_INPLACE% (%VICTORY_INPLACE_MB%MB) ^| STATIC_POLL=%VICTORY_SDE_STATIC_POLL%..%VICTORY_SDE_STATIC_MAX%
echo        Telemetria CSV: %VICTORY_TELEMETRY_CSV%
echo        Log: %LOG_FILE%
echo.

"%SDE_EXE%" -hsw -raise_int3 -emit-illegal-insts 0 -chip-check-ignore-isaset CLZERO -chip-check-ignore-isaset SSE4A -chip-check-ignore-isaset MONITORX -chip-check-ignore-isaset CLWB -- "%POLARIS_EXE%" run "%GAME_EXE%" --execute --console %CONSOLE% > "%LOG_FILE%" 2>&1
set "RC=%ERRORLEVEL%"

echo.
echo Processo finalizado com codigo %RC%.
echo Log salvo em "%LOG_FILE%".
pause
exit /b %RC%

:do_warm
echo.
echo [INFO] Passo 1/2: Traduzindo shaders.rpf para o cache Polaris nativamente (FORA do Intel SDE)...
set "VICTORY_NO_PAGE_GUARDS=1"
set "VICTORY_SAFE_COPY=0"
"%POLARIS_EXE%" shaders "%GAMEDIR%\shaders.rpf"
set "RC=%ERRORLEVEL%"
if not "%RC%"=="0" (
    echo [AVISO] Traducao de shaders terminou com codigo %RC%.
)
echo.
echo [INFO] Passo 2/2: Pre-aquecendo PSOs usados na RX 580 e salvando host-pipelines.bin...
"%POLARIS_EXE%" warm --used --library --jobs 6
set "RC=%ERRORLEVEL%"
echo.
echo Pre-aquecimento finalizado com codigo %RC%.
if /I not "%~1"=="--warm" pause
exit /b %RC%
