@echo off
setlocal
cd /d "%~dp0"
set "PATH=%PATH%;%USERPROFILE%\.cargo\bin"
set "NEED_RUST="
set "NEED_VC="

cargo --version >nul 2>nul
if errorlevel 1 set "NEED_RUST=1"

rem Goi vswhere qua PATH de tranh loi dau nhay voi thu muc co ngoac tron.
set "PATH=%PATH%;%ProgramFiles(x86)%\Microsoft Visual Studio\Installer"
set "VCDIR="
set "VSTMP=%TEMP%\9ap_vs.txt"
vswhere.exe -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath >"%VSTMP%" 2>nul
if exist "%VSTMP%" set /p VCDIR=<"%VSTMP%"
del "%VSTMP%" >nul 2>nul
if not defined VCDIR set "NEED_VC=1"

if not defined NEED_RUST if not defined NEED_VC goto build

echo May nay con thieu:
if defined NEED_RUST echo   - Rust
if defined NEED_VC echo   - Visual Studio Build Tools C++ va Windows SDK, tai vai GB
echo.
winget --version >nul 2>nul
if errorlevel 1 goto nowinget
choice /c YN /m "Tu dong cai bang winget"
if errorlevel 2 goto fail

if not defined NEED_VC goto rust
winget install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-source-agreements --accept-package-agreements --override "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
if errorlevel 1 echo [!] Cai Build Tools bao loi, van thu build tiep.
:rust
if not defined NEED_RUST goto build
winget install -e --id Rustlang.Rustup --accept-source-agreements --accept-package-agreements
rustup --version >nul 2>nul
if errorlevel 1 goto norust

:build
cargo --version >nul 2>nul
if errorlevel 1 rustup default stable-x86_64-pc-windows-msvc
cargo build --release
if errorlevel 1 goto fail
copy /y target\release\nineairprint.exe 9AirPrint.exe >nul
if errorlevel 1 goto locked
echo.
echo Xong: %~dp09AirPrint.exe
pause
exit /b 0

:nowinget
echo Khong co winget. Hay cai tay roi chay lai build.bat:
echo   Rust:        https://rustup.rs
echo   Build Tools: https://visualstudio.microsoft.com/visual-cpp-build-tools/  (chon Desktop development with C++)
goto fail
:norust
echo Chua thay cargo. Dong cua so nay, mo cua so moi roi chay lai build.bat.
goto fail
:locked
echo Khong ghi de duoc 9AirPrint.exe. Hay thoat 9AirPrint o khay he thong roi chay lai.
:fail
echo.
echo CHUA BUILD XONG.
pause
exit /b 1
