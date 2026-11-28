@echo off
setlocal EnableExtensions
title Victory Polaris Edition - AMD RX 580 2048SP (Wave64 + Mesh Compute + CAS + Polaris FG)

echo ============================================================================
echo   VICTORY POLARIS EDITION - AMD Radeon RX 580 2048SP (8 GB GDDR5)
echo   Integracao: C:\Games\VItoriaBr + Motor Polaris (D:\victory-polaris)
echo ============================================================================
echo.

set "DEFAULT_DIR=%~dp0victory-data\game"
if not exist "%DEFAULT_DIR%\game_scarlett_master.exe" (
    set "DEFAULT_DIR=C:\Games\VItoriaBr\victory-data\game"
)
set "GAMEDIR=%DEFAULT_DIR%"
if not exist "%GAMEDIR%\game_scarlett_master.exe" (
    set /p "GAMEDIR=Pasta do jogo (game_scarlett_master.exe): "
)
if not exist "%GAMEDIR%\game_scarlett_master.exe" (
    echo [ERRO] Nao encontrei "%GAMEDIR%\game_scarlett_master.exe"
    pause
    exit /b 1
)

rem Usa victory-polaris.exe local se ja copiado; senao copia/usa de D:\victory-polaris\target\release\victory.exe
set "POLARIS_EXE=%~dp0victory-polaris.exe"
if not exist "%POLARIS_EXE%" (
    if exist "D:\victory-polaris\target\release\victory.exe" (
        echo [INFO] Copiando motor Polaris de D:\victory-polaris\target\release\victory.exe...
        copy /Y "D:\victory-polaris\target\release\victory.exe" "%POLARIS_EXE%" >nul
    )
)
if not exist "%POLARIS_EXE%" (
    echo [ERRO] Nao encontrei victory-polaris.exe nem D:\victory-polaris\target\release\victory.exe
    pause
    exit /b 1
)

echo Escolha o perfil Polaris para RX 580:
echo   [1] Polaris Adaptativo (Recomendado): 854x480 -^> 720p + CAS 0.60 + Frame Gen Adaptive
echo   [2] Polaris Fluidez Maxima (FG 4x):   640x360 -^> 720p + CAS 0.60 + Frame Gen 4x
echo   [3] Polaris Balanceado (FG 2x):       854x480 -^> 720p + CAS 0.60 + Frame Gen 2x
echo   [4] Polaris Nativo Puro (Sem FG):     854x480 -^> 720p + CAS 0.50 (Renderizado puro)
echo   [5] Polaris 720p Nativo (Qualidade):  1280x720 -^> 720p + CAS 0.35 (Sem FG)
echo   [6] Pre-aquecer Cache de PSOs (victory-polaris warm --used --jobs 12)
echo   [7] Recompilar motor Polaris em D:\victory-polaris e atualizar victory-polaris.exe
echo.
set "PRESET=1"
set /p "PRESET=Escolha [1-7, Enter para 1]: "

set "VICTORY_CONFIG=%~dp0victory-polaris.toml"
set "VICTORY_POLARIS_OUTPUT=1280x720"
set "VICTORY_POLARIS_SCENE=854x480"
set "VICTORY_POLARIS_CAS=0.60"
set "VICTORY_POLARIS_FG=adaptive"
set "VICTORY_POLARIS_CADENCE=0"
set "VICTORY_MIP_BIAS=0.0"

if "%PRESET%"=="2" (
    set "VICTORY_POLARIS_OUTPUT=1280x720"
    set "VICTORY_POLARIS_SCENE=640x360"
    set "VICTORY_POLARIS_CAS=0.60"
    set "VICTORY_POLARIS_FG=4x"
    set "VICTORY_POLARIS_CADENCE=0"
    set "VICTORY_MIP_BIAS=0.0"
)
if "%PRESET%"=="3" (
    set "VICTORY_POLARIS_OUTPUT=1280x720"
    set "VICTORY_POLARIS_SCENE=854x480"
    set "VICTORY_POLARIS_CAS=0.60"
    set "VICTORY_POLARIS_FG=2x"
    set "VICTORY_POLARIS_CADENCE=0"
    set "VICTORY_MIP_BIAS=0.0"
)
if "%PRESET%"=="4" (
    set "VICTORY_POLARIS_OUTPUT=1280x720"
    set "VICTORY_POLARIS_SCENE=854x480"
    set "VICTORY_POLARIS_CAS=0.50"
    set "VICTORY_POLARIS_FG=off"
    set "VICTORY_POLARIS_CADENCE=1"
    set "VICTORY_MIP_BIAS=0.5"
)
if "%PRESET%"=="5" (
    set "VICTORY_POLARIS_OUTPUT=1280x720"
    set "VICTORY_POLARIS_SCENE=1280x720"
    set "VICTORY_POLARIS_CAS=0.35"
    set "VICTORY_POLARIS_FG=off"
    set "VICTORY_POLARIS_CADENCE=0"
    set "VICTORY_MIP_BIAS=0.0"
)
if "%PRESET%"=="6" (
    echo.
    echo [INFO] Pre-aquecendo PSOs usados na RX 580 com 12 processos...
    "%POLARIS_EXE%" warm --used --jobs 12
    pause
    exit /b %ERRORLEVEL%
)
if "%PRESET%"=="7" (
    echo.
    echo [INFO] Recompilando motor Polaris --release em D:\victory-polaris...
    call D:\victory-polaris\env-polaris.cmd
    cargo build --manifest-path D:\victory-polaris\polaris-engine\Cargo.toml --release --bin victory
    if errorlevel 1 (
        echo [ERRO] Falha na compilacao.
        pause
        exit /b 1
    )
    copy /Y "D:\victory-polaris\target\release\victory.exe" "%POLARIS_EXE%" >nul
    echo [OK] victory-polaris.exe atualizado com sucesso!
    echo [INFO] Pre-aquecendo PSOs usados para o novo executavel...
    "%POLARIS_EXE%" warm --used --jobs 12
    pause
    exit /b %ERRORLEVEL%
)

rem === Configuracoes validadas de memoria, VRAM, CPU e estabilidade na RX 580 ===
set "VICTORY_LOG=warn,victory_gpu::polaris_fg=info"
set "VICTORY_PANEL=1"
set "VICTORY_TELEMETRY_CSV=%~dp0polaris_telemetry.csv"
set "VICTORY_FRAME_INTERVAL_US=1000"
set "VICTORY_THIN=1"
set "VICTORY_JOIN_PARTS=8"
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
set "VICTORY_SOFT_VIEWS=copies"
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
set "VICTORY_ALLOCATOR_TRIM_S=15"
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
set "VICTORY_SYNC_IN_PLACE=1"
set "VICTORY_SPANS_QUICK=1"
set "VICTORY_SYNC_FINE=1"
set "VICTORY_HEAP_SYNC_AT_SUBMIT=1"
set "VICTORY_PORT_CONSTANTS=1"
set "VICTORY_INPLACE=1"
set "VICTORY_INPLACE_MB=1024"
set "VICTORY_FAULT_UNLOCKED=1"
set "VICTORY_COPY_BESIDE=1"
set "VICTORY_STORE_BESIDE=1"
set "VICTORY_AMBIENT=1.0"
set "VICTORY_AMBIENT_ONCE=1"
set "VICTORY_AMBIENT_FLOOR=0.055"
set "VICTORY_AMBIENT_SHADE=0.5,0.6"
set "VICTORY_AMBIENT_AIR=1.0"
set "VICTORY_AMBIENT_SPECULAR=1,0.2"
set "VICTORY_WATER_LIGHT=0"
set "VICTORY_EARLY_DEPTH=1"
set "VICTORY_LEAVE_OUT=02384a60fda6f2d0,731a39171b568298"
set "VICTORY_PIPELINE_BOOK=1"
set "VICTORY_PIPELINE_WAIT_MS=5"
set "VICTORY_SCREEN_WAIT_MS=50"

echo.
echo [INFO] Iniciando GTA VI Polaris RX 580:
echo        Output=%VICTORY_POLARIS_OUTPUT% ^| Scene=%VICTORY_POLARIS_SCENE% ^| CAS=%VICTORY_POLARIS_CAS% ^| FG=%VICTORY_POLARIS_FG%
echo        Telemetria CSV: %VICTORY_TELEMETRY_CSV%
echo        Log: %~dp0log_polaris.txt
echo.
"%POLARIS_EXE%" run "%GAMEDIR%\game_scarlett_master.exe" --execute --console series-x > "%~dp0log_polaris.txt" 2>&1
echo.
echo Processo finalizado com codigo %ERRORLEVEL%.
echo Log salvo em "%~dp0log_polaris.txt".
pause
