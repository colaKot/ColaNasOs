@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0\apps\colanas_os"

set "FLUTTER=flutter"
where flutter >nul 2>nul || set "FLUTTER=C:\dev\flutter\bin\flutter.bat"
if not "%FLUTTER%"=="flutter" if not exist "%FLUTTER%" (
  echo [x] 找不到 flutter：请把脚本里的 FLUTTER 改成你的 flutter 路径
  pause
  exit /b 1
)

echo 构建 Flutter Web 产物 → apps\colanas_os\build\web
REM --wasm：产出 dart2wasm + skwasm（wasm 路径）与 JS 回退（main.dart.js）双构建；冷构建约 95s
REM （纯 JS 约 12~37s），只在交付 / 打包 / 验收时跑，日常开发用 dev.bat 热重载。
REM --no-wasm-dry-run：抑制多余的 dart2wasm 演练检查，保留既有约定。
call %FLUTTER% build web --release --wasm --no-wasm-dry-run
if errorlevel 1 (
  echo [x] Web 构建失败
  pause
  exit /b 1
)

REM 构建号：入口/引擎换成带版本号的 URL（main.dart.js?v=<buildId>、canvaskit/<hash>/），
REM 内核据此给 immutable 长缓存 —— 打开命中缓存不重新下载/编译，升级后 URL 变了也不会读到旧产物。
node "%~dp0tool\stamp-web.js"
if errorlevel 1 (
  echo [x] 生成构建号失败（内核会退回 no-cache，页面仍可用，但每次打开都会全量重下）
  pause
  exit /b 1
)
echo.
echo [ok] 产物已更新：内核重启后即可在 http://127.0.0.1:7788 访问
endlocal