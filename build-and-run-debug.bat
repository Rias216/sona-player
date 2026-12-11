@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "SONA_BUILD_DEBUG=1"
call "%~dp0build-and-run.bat" %*
exit /b %ERRORLEVEL%
