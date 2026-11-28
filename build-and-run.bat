@echo off
setlocal
cd /d "%~dp0"
if errorlevel 1 exit /b 1

set "SONA_EXE=%~dp0target\x86_64-pc-windows-msvc\release\sona.exe"

echo Building Sona (release)...
cargo build --release --locked --target x86_64-pc-windows-msvc --target-dir "%~dp0target"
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

echo Starting Sona...
start "" "%SONA_EXE%" %*
exit /b %errorlevel%
