@echo off
setlocal
cd /d "%~dp0"
if errorlevel 1 exit /b 1

set "SONA_EXE=%~dp0target\debug\sona.exe"
if not exist "%SONA_EXE%" (
    echo Debug build not found: "%SONA_EXE%"
    pause
    exit /b 1
)

start "" "%SONA_EXE%" %*
exit /b %errorlevel%
