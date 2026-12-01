@echo off
setlocal EnableExtensions
title Victory Polaris RX 580 - MODO NATIVO XEON (SEM Intel SDE!)

set "ROOT=%~dp0"
set "GAMEDIR=E:\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "GAME_EXE=%GAMEDIR%\game_scarlett_master.exe"
set "POLARIS_EXE=%ROOT%target\release\victory.exe"
set "VICTORY_CONFIG=%ROOT%victory-polaris.toml"
set "MANIFEST_DIR=E:\victory-polaris-data\ivybridge-manifests"
set "SETTINGS_DIR=E:\victory-polaris-data\data\7952987A\storage\settings"
set "SETTINGS_ACTIVE=%SETTINGS_DIR%\settings.xml"
set "SETTINGS_DEFAULT=%SETTINGS_DIR%\settings.default.xml"
set "SETTINGS_DEFAULT720=%SETTINGS_DIR%\settings.default720.xml"
set "SETTINGS_ULTRALOW=%SETTINGS_DIR%\settings.ultralow.xml"
set "SETTINGS_ULTRALOW720=%SETTINGS_DIR%\settings.ultralow720.xml"
set "LOG_FILE=%ROOT%log_polaris_nativo_xeon.txt"

if not exist "E:\victory-polaris-data\cache" mkdir "E:\victory-polaris-data\cache" >nul 2>&1
if not exist "E:\victory-polaris-data\data" mkdir "E:\victory-polaris-data\data" >nul 2>&1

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
if not exist "%MANIFEST_DIR%\game_scarlett_master.exe.ivybridge.txt" (
    echo [ERRO] Manifesto Ivy Bridge nao encontrado em: "%MANIFEST_DIR%"
    echo        Gere com tools\make_ivybridge_native_manifest.py antes de rodar nativamente.
    exit /b 1
)

rem === Modo de verificacao rapida (--check) ===
if /I "%~1"=="--check" (
    echo [CHECK] OK - Modo Nativo Xeon Ivy Bridge - SEM Intel SDE:
    echo   Engine:    %POLARIS_EXE%
    echo   Game:      %GAME_EXE%
    echo   Config:    %VICTORY_CONFIG%
    echo   Manifests: %MANIFEST_DIR%
    exit /b 0
)

echo ============================================================================
echo   VICTORY POLARIS EDITION - MODO NATIVO XEON IVY BRIDGE (SEM INTEL SDE!)
echo   Camada Nativa: AVX2-^>AVX1 in-place + Stubs Nativos (BMI/FMA/AVX2/LZCNT) + VEH
echo ============================================================================
echo.
echo Escolha o perfil Polaris para RX 580 (SEM SDE):
echo   [1] Series S 1080p UI Nativa + 540p-^>1080p + FG 2x (Recomendado - Page Guards Nativos)
echo   [2] Series S 1080p UI Nativa + 540p-^>1080p + FG 2x (Compat: Sem Page Guards)
echo   [3] Series S 1080p UI Nativa + 720p-^>1080p + FG 2x (Qualidade Padrao S)
echo   [4] Series S 1080p UI Nativa + 540p-^>1080p (Sem FG - Latencia Real)
echo   [5] Series S 1080p UI Nativa + 540p-^>1080p + FG 2x + FMA Exato (VEH)
echo   [6] Ultra Low Mundo Aberto + FG 3x (Render Dist/Nuvens/Volumetria + Soft Views)
echo   [7] Ultra Low Mundo Aberto + FG 2x (Menos Artefatos, Mesmo Boost Real)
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
set "VICTORY_POLARIS_MAX_OUTPUT="
set "VICTORY_SERIES_S_TEMPORAL=1"
set "VICTORY_SERIES_S_SCALE=0.5"
set "VICTORY_POLARIS_CAS=0.60"
set "VICTORY_POLARIS_FG=2x"
set "VICTORY_POLARIS_FG_MIN_FPS=1.5"
set "VICTORY_POLARIS_CADENCE=1"
set "VICTORY_POLARIS_ULTRA_LOW=0"
set "VICTORY_SOFT_VIEWS="
set "VICTORY_MIP_BIAS=0.0"
set "VICTORY_TEXTURE_BUDGET_MB=2816"
set "VICTORY_TEXSPK_PASS_MS=16"
set "VICTORY_INPLACE=0"
set "VICTORY_INPLACE_MB=1024"
set "VICTORY_NO_PAGE_GUARDS=0"
set "VICTORY_IVYBRIDGE_STUB_FMA=1"
set "SETTINGS_PROFILE=default"

if "%PRESET%"=="2" (
    set "VICTORY_NO_PAGE_GUARDS=1"
)
if "%PRESET%"=="3" (
    set "VICTORY_SERIES_S_SCALE="
    set "VICTORY_POLARIS_CAS=0.55"
)
if "%PRESET%"=="4" (
    set "VICTORY_POLARIS_FG=off"
    set "VICTORY_POLARIS_CAS=0.55"
)
if "%PRESET%"=="5" (
    set "VICTORY_IVYBRIDGE_STUB_FMA=0"
)
if "%PRESET%"=="6" (
    set "VICTORY_POLARIS_FG=3x"
    set "VICTORY_POLARIS_FG_MIN_FPS=0.8"
    set "VICTORY_POLARIS_CAS=0.55"
    set "VICTORY_POLARIS_CADENCE=2"
    set "VICTORY_POLARIS_ULTRA_LOW=1"
    set "VICTORY_SOFT_VIEWS=copies"
    set "SETTINGS_PROFILE=ultralow"
)
if "%PRESET%"=="7" (
    set "VICTORY_POLARIS_FG=2x"
    set "VICTORY_POLARIS_FG_MIN_FPS=0.8"
    set "VICTORY_POLARIS_CAS=0.55"
    set "VICTORY_POLARIS_CADENCE=2"
    set "VICTORY_POLARIS_ULTRA_LOW=1"
    set "VICTORY_SOFT_VIEWS=copies"
    set "SETTINGS_PROFILE=ultralow"
)

echo.
echo Teto de upscaling / resolucao maxima de saida:
echo   [1] 1080p (padrao - upscaling ate 1920x1080)
echo   [2] 720p maximo (upscaling travado em 1280x720 - mais leve na RX 580 + FG)
echo.

set "UPSCALE_CAP=1"
if not "%~2"=="" (
    set "UPSCALE_CAP=%~2"
) else if "%~1"=="" (
    set /p "UPSCALE_CAP=Escolha [1-2, Enter para 1]: "
)

if "%UPSCALE_CAP%"=="2" (
    set "VICTORY_POLARIS_MAX_OUTPUT=1280x720"
    set "VICTORY_SERIES_S_SCALE=0.75"
    if "%PRESET%"=="3" set "VICTORY_SERIES_S_SCALE=1.0"
    if "%PRESET%"=="6" set "VICTORY_SERIES_S_SCALE=0.6667"
    if "%PRESET%"=="7" set "VICTORY_SERIES_S_SCALE=0.6667"
    if /I "%SETTINGS_PROFILE%"=="ultralow" (
        set "SETTINGS_PROFILE=ultralow720"
    ) else (
        set "SETTINGS_PROFILE=default720"
    )
)

echo.
echo Qualidade / nitidez das texturas:
echo   [1] Nitidas / Nativas (Recomendado - MIP_BIAS=0.0, 2816 MB VRAM, 0 perda de FPS)
echo   [2] Equilibradas (MIP_BIAS=0.50, 2304 MB VRAM)
echo   [3] Leves / Economia VRAM (MIP_BIAS=1.0, 2048 MB VRAM - modo antigo)
echo.

set "TEX_QUALITY=1"
if not "%~3"=="" (
    set "TEX_QUALITY=%~3"
) else if "%~1"=="" (
    set /p "TEX_QUALITY=Escolha [1-3, Enter para 1]: "
)

if "%TEX_QUALITY%"=="2" (
    set "VICTORY_MIP_BIAS=0.50"
    set "VICTORY_TEXTURE_BUDGET_MB=2304"
    set "VICTORY_TEXSPK_PASS_MS=12"
)
if "%TEX_QUALITY%"=="3" (
    set "VICTORY_MIP_BIAS=1.0"
    set "VICTORY_TEXTURE_BUDGET_MB=2048"
    set "VICTORY_TEXSPK_PASS_MS=8"
)

rem === Aplica o perfil settings.xml correspondente (preservando Preset 1-5 1080p intocado) ===
if not exist "%SETTINGS_DEFAULT%" (
    if exist "%SETTINGS_ACTIVE%" copy /Y "%SETTINGS_ACTIVE%" "%SETTINGS_DEFAULT%" >nul
)
if /I "%SETTINGS_PROFILE%"=="ultralow720" (
    if exist "%SETTINGS_ULTRALOW720%" copy /Y "%SETTINGS_ULTRALOW720%" "%SETTINGS_ACTIVE%" >nul
)
if /I "%SETTINGS_PROFILE%"=="ultralow" (
    if exist "%SETTINGS_ULTRALOW%" copy /Y "%SETTINGS_ULTRALOW%" "%SETTINGS_ACTIVE%" >nul
)
if /I "%SETTINGS_PROFILE%"=="default720" (
    if exist "%SETTINGS_DEFAULT720%" copy /Y "%SETTINGS_DEFAULT720%" "%SETTINGS_ACTIVE%" >nul
)
if /I "%SETTINGS_PROFILE%"=="default" (
    if exist "%SETTINGS_DEFAULT%" copy /Y "%SETTINGS_DEFAULT%" "%SETTINGS_ACTIVE%" >nul
)

rem === Modo de exibicao 16:9 correto ===
set "FS_CHOICE=S"
if "%~1"=="" (
    set /p "FS_CHOICE=Tela cheia sem bordas 16:9? [S/n, Enter para Sim]: "
)
if /I "%FS_CHOICE%"=="N" (
    set "VICTORY_FULLSCREEN=0"
    if "%UPSCALE_CAP%"=="2" (
        set "VICTORY_WINDOW_MAX=1280x720"
    ) else (
        set "VICTORY_WINDOW_MAX=1920x1080"
    )
) else (
    set "VICTORY_FULLSCREEN=1"
)

rem === Camada Nativa Ivy Bridge (SEM Intel SDE!) ===
set "VICTORY_IVYBRIDGE_NATIVE=1"
set "VICTORY_IVYBRIDGE_MANIFESTS=%MANIFEST_DIR%"
set "VICTORY_SKIP_CPU_CHECK=1"
set "VICTORY_SAFE_COPY=1"
set "VICTORY_NO_PROACTIVE_WS_TRIM=1"
set "VICTORY_WATCHDOG_SECS=300"

rem === Configuracoes validadas Polaris RX 580 ajustadas para 16 GB RAM + 8 GB VRAM ===
set "VICTORY_LOG=warn,victory_gpu::polaris_fg=info,victory_gpu::polaris_submit=info,victory_gpu::port=info,victory_gpu::pipeline::make=info,victory_gpu::dxgi=info,victory_loader::ivybridge_manifest=info,victory_loader::ivybridge_emu=info"
set "VICTORY_PANEL=1"
set "VICTORY_TELEMETRY_CSV=%ROOT%polaris_telemetry_nativo.csv"
set "VICTORY_FRAME_INTERVAL_MS=16.667"
set "VICTORY_THIN=1"
set "VICTORY_ASYNC_SUBMIT=1"
set "VICTORY_PLACED_ORDER=0"
set "VICTORY_JOIN_PARTS=4"
set "VICTORY_WIDE_THREADS=4"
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
set "VICTORY_PASSES_HOT=1"
set "VICTORY_HELPER_PRIORITY=1"
set "VICTORY_WC_NO_BACK=1"
set "VICTORY_WC_NO_BACK_MIN_KB=256"
set "VICTORY_BUFFERS_AHEAD=0"
set "VICTORY_WINDOW_KB=256"
set "VICTORY_WINDOW_TAILS=1"
set "VICTORY_MEMORY_CARD_MB=512"
set "VICTORY_BVH_BUILDER=0"
set "VICTORY_WAIT_RESIDENT=0"
set "VICTORY_KEEP_FREED=0"
set "VICTORY_STAGING_MAX_MB=32"
set "VICTORY_CARD_BUFFERS=1"
set "VICTORY_CARD_BUFFERS_MIN_KB=64"
set "VICTORY_CARD_BUFFERS_MB=1024"
set "VICTORY_CARD_WINDOWS_MB=512"
set "VICTORY_TEXTURE_POOL=1"
set "VICTORY_TEXTURE_KEEP=0"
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
set "VICTORY_PORT_CONSTANTS=1"
if "%VICTORY_NO_PAGE_GUARDS%"=="0" (
    set "VICTORY_FAULT_UNLOCKED=1"
    set "VICTORY_COPY_BESIDE=1"
    set "VICTORY_STORE_BESIDE=1"
) else (
    set "VICTORY_FAULT_UNLOCKED=0"
    set "VICTORY_COPY_BESIDE=0"
    set "VICTORY_STORE_BESIDE=0"
)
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
echo [INFO] Iniciando GTA VI Polaris RX 580 NATIVAMENTE no Xeon E5-2650 v2 (SEM Intel SDE!)...
echo        Console=%CONSOLE% ^| MaxOut=%VICTORY_POLARIS_MAX_OUTPUT% ^| Scale=%VICTORY_SERIES_S_SCALE% ^| CAS=%VICTORY_POLARIS_CAS% ^| FG=%VICTORY_POLARIS_FG% (min=%VICTORY_POLARIS_FG_MIN_FPS%)
echo        UltraLow=%VICTORY_POLARIS_ULTRA_LOW% ^| Cadence=%VICTORY_POLARIS_CADENCE% ^| SoftViews=%VICTORY_SOFT_VIEWS% ^| Settings=%SETTINGS_PROFILE%
echo        Texturas: MipBias=%VICTORY_MIP_BIAS% ^| Budget=%VICTORY_TEXTURE_BUDGET_MB%MB ^| StagePass=%VICTORY_TEXSPK_PASS_MS%ms
echo        CPU Submit Opt: PortConst=%VICTORY_PORT_CONSTANTS% ^| JoinParts=%VICTORY_JOIN_PARTS% ^| WideThreads=%VICTORY_WIDE_THREADS% ^| Beside=%VICTORY_COPY_BESIDE%/%VICTORY_STORE_BESIDE% ^| FaultUnlocked=%VICTORY_FAULT_UNLOCKED%
echo        Ivy Bridge Nativo: MANIFESTS=%MANIFEST_DIR% ^| STUB_FMA=%VICTORY_IVYBRIDGE_STUB_FMA% ^| NO_PAGE_GUARDS=%VICTORY_NO_PAGE_GUARDS%
echo        Telemetria CSV: %VICTORY_TELEMETRY_CSV%
echo        Log: %LOG_FILE%
echo.

"%POLARIS_EXE%" run "%GAME_EXE%" --execute --console %CONSOLE% > "%LOG_FILE%" 2>&1
set "RC=%ERRORLEVEL%"

echo.
echo Processo finalizado com codigo %RC%.
echo Log salvo em "%LOG_FILE%".
pause
exit /b %RC%
