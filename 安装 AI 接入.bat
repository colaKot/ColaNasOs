@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
where node >nul 2>nul
if errorlevel 1 (
  echo 未找到 Node.js，请在 ColaNasOs 的「设置 - AI 接入」里点击「一键接入」。
  pause
  exit /b 1
)
node "%~dp0tool\cli\ai_install.js"
echo.
pause