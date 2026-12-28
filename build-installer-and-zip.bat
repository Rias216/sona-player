@echo off
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0"
if errorlevel 1 exit /b 1

if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
set "SONA_POWERSHELL=powershell.exe"
where.exe pwsh.exe >nul 2>&1
if not errorlevel 1 set "SONA_POWERSHELL=pwsh.exe"
"%SONA_POWERSHELL%" -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\package.ps1" -InstallCompiler %*
if errorlevel 1 (
    echo.
    echo Packaging failed.
    pause
    exit /b 1
)

echo.
pause
exit /b 0
