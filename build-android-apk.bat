@echo off
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0"
if errorlevel 1 exit /b 1

if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
set "ANDROID_DIR=%~dp0android"
set "SONA_ANDROID_GRADLE=%ANDROID_DIR%\app\build.gradle"
set "UNSIGNED_APK=%ANDROID_DIR%\app\build\outputs\apk\release\app-release-unsigned.apk"
set "SIGNING_DIR=%ANDROID_DIR%\.signing"
set "KEYSTORE=%SIGNING_DIR%\sona-release.p12"
set "SIGNING_PASSWORDS=%SIGNING_DIR%\passwords.txt"

if not exist "%KEYSTORE%" (
    echo Keystore not found: "%KEYSTORE%"
    goto :failed
)

if not exist "%SIGNING_PASSWORDS%" (
    echo Signing passwords file not found: "%SIGNING_PASSWORDS%"
    goto :failed
)

set "APP_VERSION="
for /f "usebackq delims=" %%V in (`powershell.exe -NoProfile -Command "$l = Select-String -LiteralPath $env:SONA_ANDROID_GRADLE -SimpleMatch 'versionName' | Select-Object -First 1; if ($l) { ($l.Line -split [char]39)[1] }"`) do set "APP_VERSION=%%V"
if not defined APP_VERSION (
    echo Could not read the app version from "%SONA_ANDROID_GRADLE%".
    goto :failed
)
set "APK_OUTPUT_DIR=%SONA_APK_OUTPUT_DIR%"
if not defined APK_OUTPUT_DIR for /f "usebackq delims=" %%D in (`powershell.exe -NoProfile -Command "[Environment]::GetFolderPath('Desktop')"`) do set "APK_OUTPUT_DIR=%%D"
if not defined APK_OUTPUT_DIR (
    echo Could not find the Desktop folder. Set SONA_APK_OUTPUT_DIR to an existing folder.
    goto :failed
)
if not exist "%APK_OUTPUT_DIR%\." (
    echo APK destination folder not found: "%APK_OUTPUT_DIR%"
    goto :failed
)

set "SDK_ROOT=%ANDROID_HOME%"
if not defined SDK_ROOT set "SDK_ROOT=%ANDROID_SDK_ROOT%"
if not defined SDK_ROOT set "SDK_ROOT=%LOCALAPPDATA%\Android\Sdk"

set "APKSIGNER="
for /f "usebackq delims=" %%A in (`powershell.exe -NoProfile -Command "Get-ChildItem -LiteralPath (Join-Path $env:SDK_ROOT 'build-tools') -Filter 'apksigner.bat' -Recurse -ErrorAction SilentlyContinue | Sort-Object { $_.Directory.Name } -Descending | Select-Object -First 1 -ExpandProperty FullName"`) do set "APKSIGNER=%%A"

if not defined APKSIGNER (
    echo Could not find apksigner.bat under "%SDK_ROOT%\build-tools".
    echo Set ANDROID_HOME or install Android SDK Build-Tools.
    goto :failed
)

echo Building Sona Android release APK (arm64-v8a)...
call "%ANDROID_DIR%\gradlew.bat" -p "%ANDROID_DIR%" assembleRelease -PsonaAbis=arm64-v8a
if errorlevel 1 (
    echo.
    echo Gradle build failed!
    goto :failed
)

if not exist "%UNSIGNED_APK%" (
    echo.
    echo Build output not found: "%UNSIGNED_APK%"
    goto :failed
)

set "APK_NAME=Sona-%APP_VERSION%-arm64-v8a.apk"
set "SIGNED_APK=%ANDROID_DIR%\app\build\outputs\apk\release\%APK_NAME%"
set "OUTPUT_APK=%APK_OUTPUT_DIR%\%APK_NAME%"

echo.
echo Signing APK with "%KEYSTORE%"...
rem apksigner reads the keystore password on line 1 and the key password on line 2.
call "%APKSIGNER%" sign --ks "%KEYSTORE%" --ks-key-alias sona-release ^
    --ks-pass "file:%SIGNING_PASSWORDS%" --key-pass "file:%SIGNING_PASSWORDS%" ^
    --out "%SIGNED_APK%" "%UNSIGNED_APK%"
if errorlevel 1 (
    echo.
    echo APK signing failed!
    goto :failed
)

echo.
echo Copying "%APK_NAME%" to "%APK_OUTPUT_DIR%"...
copy /y "%SIGNED_APK%" "%OUTPUT_APK%" >nul
if errorlevel 1 (
    echo.
    echo Failed to copy APK to "%OUTPUT_APK%"
    goto :failed
)

echo.
echo Done!
echo   Built:   "%SIGNED_APK%"
echo   Copy:    "%OUTPUT_APK%"
echo.
exit /b 0

:failed
pause
exit /b 1
