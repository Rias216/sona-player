@echo off
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0"
if errorlevel 1 exit /b 1

if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where.exe cargo.exe >nul 2>&1
if errorlevel 1 (
    echo Cargo was not found. Install Rust with rustup and try again.
    pause
    exit /b 1
)

set "SONA_PROFILE=release"
set "SONA_CARGO_PROFILE=--release"
if "%SONA_BUILD_DEBUG%"=="1" (
    set "SONA_PROFILE=debug"
    set "SONA_CARGO_PROFILE="
)
set "SONA_EXE=%~dp0target\x86_64-pc-windows-msvc\%SONA_PROFILE%\sona.exe"

echo Building Sona (%SONA_PROFILE%)...
cargo.exe build %SONA_CARGO_PROFILE% --locked --target x86_64-pc-windows-msvc --target-dir "%~dp0target"
if errorlevel 1 (
    echo.
    echo Build failed!
    pause
    exit /b 1
)

if not exist "%SONA_EXE%" (
    echo.
    echo Build output not found: "%SONA_EXE%"
    pause
    exit /b 1
)

echo.
echo Built: "%SONA_EXE%"
echo Starting Sona...
start "" /wait "%SONA_EXE%" %*
set "SONA_EXIT=%ERRORLEVEL%"
if not "%SONA_EXIT%"=="0" (
    echo.
    echo Sona exited with code %SONA_EXIT%.
    if defined SONA_DATA_DIR (
        echo Log: "%SONA_DATA_DIR%\logs\sona.log"
    ) else (
        echo Log: "%LOCALAPPDATA%\Sona\logs\sona.log"
    )
    pause
    exit /b %SONA_EXIT%
)
exit /b 0
