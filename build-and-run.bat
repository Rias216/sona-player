@echo off
setlocal
cd /d "%~dp0"

echo Building Sona (release)...
cargo build --release
if errorlevel 1 (
    echo.
    echo Build failed!
    pause
    exit /b 1
)

echo Starting Sona...
start "" "%~dp0target\release\sona.exe" %*
