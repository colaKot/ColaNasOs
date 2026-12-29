@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

echo ==========================================================
echo  ColaNasOs server packaging - RUST (default and only release path)
echo    server : dist_installer\ColaNasOs-Server-^<ver^>-Setup.exe (Rust tray + kernel + web)
echo    signed : npm run dist:signed  (same filename, Authenticode signed)
echo    client : build-pc.bat      -^> dist_installer\ColaNasOs-Client-^<ver^>-Setup.exe
echo    android: build-android.bat -^> dist_installer\ColaNasOs-Client-^<ver^>-android-arm64.apk
echo ==========================================================
echo.

if not exist "apps\colanas_os\build\web\index.html" (
  echo [x] 缺少 Web 产物：安装包内会没有界面。
  echo     请先执行  build-web.bat
  pause
  exit /b 1
)
if not exist "vendor\models" (
  echo [!] 缺少 vendor\models：安装包不含本地 AI 模型（人脸/场景会不可用）。
)
echo [1/2] 构建 Rust 服务端安装器...
call npm run dist || (echo [x] 打包失败 & pause & exit /b 1)
echo [2/2] 校验安装器产物...
call node tool\check\installer.js || (echo [x] 产物校验失败 & pause & exit /b 1)
echo.
echo [ok] server installer (Rust): dist_installer\ColaNasOs-Server-^<ver^>-Setup.exe
echo      client: build-pc.bat   android: build-android.bat
endlocal