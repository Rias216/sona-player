@echo off
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0"
if errorlevel 1 exit /b 1

set "ANDROID_DIR=%~dp0android"
set "UNSIGNED_APK=%ANDROID_DIR%\app\build\outputs\apk\release\app-release-unsigned.apk"
set "SIGNING_DIR=%ANDROID_DIR%\.signing"
set "KEYSTORE=%SIGNING_DIR%\sona-release.p12"
set "SIGNING_PASSWORDS=%SIGNING_DIR%\passwords.txt"

if not exist "%KEYSTORE%" (
    echo Keystore not found: "%KEYSTORE%"
    exit /b 1
)

if not exist "%SIGNING_PASSWORDS%" (
    echo Signing passwords file not found: "%SIGNING_PASSWORDS%"
    exit /b 1
)

set "APP_VERSION="
for /f "usebackq delims=" %%V in (`powershell -NoProfile -Command "$l = Select-String -Path '%ANDROID_DIR%\app\build.gradle' -SimpleMatch 'versionName' | Select-Object -First 1; ($l.Line -split [char]39)[1]"`) do set "APP_VERSION=%%V"
if not defined APP_VERSION exit /b 1
for /f "usebackq delims=" %%D in (`powershell -NoProfile -Command "[Environment]::GetFolderPath('Desktop')"`) do set "DESKTOP_DIR=%%D"

set "SDK_ROOT=%ANDROID_HOME%"
if not defined SDK_ROOT set "SDK_ROOT=%ANDROID_SDK_ROOT%"
if not defined SDK_ROOT set "SDK_ROOT=%LOCALAPPDATA%\Android\Sdk"

set "APKSIGNER="
for /f "usebackq delims=" %%A in (`powershell -NoProfile -Command "Get-ChildItem -Path '%SDK_ROOT%\build-tools' -Filter 'apksigner.bat' -Recurse -ErrorAction SilentlyContinue | Sort-Object { $_.Directory.Name } -Descending | Select-Object -First 1 -ExpandProperty FullName"`) do set "APKSIGNER=%%A"

if not defined APKSIGNER (
    echo Could not find apksigner.bat under "%SDK_ROOT%\build-tools".
    echo Set ANDROID_HOME or install Android SDK Build-Tools.
    exit /b 1
)

echo Building Sona Android release APK (arm64-v8a)...
call "%ANDROID_DIR%\gradlew.bat" -p "%ANDROID_DIR%" assembleRelease -PsonaAbis=arm64-v8a
if errorlevel 1 (
    echo.
    echo Gradle build failed!
    exit /b 1
)

if not exist "%UNSIGNED_APK%" (
    echo.
    echo Build output not found: "%UNSIGNED_APK%"
    exit /b 1
)

set "APK_NAME=Sona-%APP_VERSION%-arm64-v8a.apk"
set "SIGNED_APK=%ANDROID_DIR%\app\build\outputs\apk\release\%APK_NAME%"
set "DESKTOP_APK=%DESKTOP_DIR%\%APK_NAME%"

echo.
echo Signing APK with "%KEYSTORE%"...
rem apksigner reads the keystore password on line 1 and the key password on line 2.
call "%APKSIGNER%" sign --ks "%KEYSTORE%" --ks-key-alias sona-release ^
    --ks-pass "file:%SIGNING_PASSWORDS%" --key-pass "file:%SIGNING_PASSWORDS%" ^
    --out "%SIGNED_APK%" "%UNSIGNED_APK%"
if errorlevel 1 (
    echo.
    echo APK signing failed!
    exit /b 1
)

echo.
echo Copying "%APK_NAME%" to Desktop...
copy /y "%SIGNED_APK%" "%DESKTOP_APK%" >nul
if errorlevel 1 (
    echo.
    echo Failed to copy APK to "%DESKTOP_APK%"
    exit /b 1
)

echo.
echo Done!
echo   Built:   "%SIGNED_APK%"
echo   Desktop: "%DESKTOP_APK%"
echo.
exit /b 0
