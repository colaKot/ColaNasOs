; ColaNasOs 服务端 自定义 NSIS 安装器（P5-T2/T3；2.0.3 起去过渡期 `_Rust` 命名）
;
; 与旧版 Electron 安装器完全独立：
;   - 安装目录默认 %LOCALAPPDATA%\Programs\ColaNasOsServer
;   - 卸载注册表 HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ColaNasOs
;   - 自启值 HKCU\...\Run\ColaNasOs（由托盘壳维护，卸载时清理）
;   - 升级：先把旧安装目录改名为 .prev，再解压新文件；失败自动回滚旧目录
;   - 2.0.2 及更早的 `_Rust` 过渡安装（ColaNasOsServer_Rust 目录 / 注册表 / 快捷方式 / 自启）安装时一并清理
;   - 卸载保留数据目录 %APPDATA%\colanas_os_server
;
; 由 tool/build-pack-rust.js 以 /DSTAGE_DIR= /DOUT_FILE= /DVERSION= /DICON= 调用。

Unicode true

!include "MUI2.nsh"
!include "LogicLib.nsh"

!ifndef STAGE_DIR
  !error "STAGE_DIR not defined"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE not defined"
!endif
!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef ICON
  !define ICON "..\resources\icon.ico"
!endif

!define APP_NAME "ColaNasOs 服务端"
!define APP_EXE "ColaNasOs.exe"
!define SERVER_EXE "colanas-server.exe"
!define UNINSTALL_NAME "Uninstall ColaNasOs.exe"
!define INSTALL_DIR_NAME "ColaNasOsServer"
!define REG_APP "Software\ColaNasOs"
!define REG_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\ColaNasOs"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define RUN_VALUE "ColaNasOs"
!define RUN_LEGACY "electron.app.ColaNasOs 服务端_Rust"
; ---- 2.0.2 及更早的 `_Rust` 过渡安装：只在清理时引用，不再作为新名字使用 ----
!define LEGACY_DIR "$LOCALAPPDATA\Programs\ColaNasOsServer_Rust"
!define LEGACY_APP_NAME "ColaNasOs 服务端_Rust"
!define LEGACY_APP_EXE "ColaNasOs_Rust.exe"
!define LEGACY_REG_APP "Software\ColaNasOs_Rust"
!define LEGACY_REG_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\ColaNasOs_Rust"
!define LEGACY_RUN_VALUE "ColaNasOs_Rust"

Name "${APP_NAME}"
OutFile "${OUT_FILE}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\${INSTALL_DIR_NAME}"
InstallDirRegKey HKCU "${REG_APP}" "InstallLocation"
!ifdef COLANAS_NSIS_TEST
  SetCompressor zlib
!else
  SetCompressor /SOLID lzma
!endif
Icon "${ICON}"
UninstallIcon "${ICON}"
BrandingText "${APP_NAME} v${VERSION}"

VIProductVersion "${VERSION}.0"
VIFileVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP_NAME} 安装程序"
VIAddVersionKey "FileVersion" "${VERSION}.0"
VIAddVersionKey "CompanyName" "ColaNasOs"
VIAddVersionKey "LegalCopyright" "Copyright (C) 2026 ColaNasOs"

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即启动 ${APP_NAME}"
!define MUI_FINISHPAGE_RUN_NOTCHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

!macro STOP_APP
  DetailPrint "正在关闭已运行的服务端..."
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.StartsWith('$INSTDIR', 'CurrentCultureIgnoreCase') } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }"`
  Pop $0
  ${If} $0 != 0
    ; 兜底强杀：不带 /T，避免把内核拉起的「更新救援」PowerShell（等待安装结束后启动新托盘壳）一起杀掉
    nsExec::Exec 'taskkill /F /IM "${APP_EXE}"'
    Pop $0
    nsExec::Exec 'taskkill /F /IM "${SERVER_EXE}"'
    Pop $0
  ${EndIf}
  ; 给系统一点时间交出文件句柄
  Sleep 900
!macroend

!macro CLEAN_LEGACY
  ; 清理 2.0.2 及更早的 `_Rust` 过渡安装：旧目录进程、安装目录、快捷方式、注册表、自启值
  IfFileExists "${LEGACY_DIR}\${LEGACY_APP_EXE}" 0 legacy_regs
    nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.StartsWith('${LEGACY_DIR}', 'CurrentCultureIgnoreCase') } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }"`
    Pop $0
    Sleep 700
    RMDir /r "${LEGACY_DIR}"
  legacy_regs:
  RMDir /r "${LEGACY_DIR}.prev"
  Delete "$DESKTOP\${LEGACY_APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${LEGACY_APP_NAME}"
  DeleteRegValue HKCU "${RUN_KEY}" "${LEGACY_RUN_VALUE}"
  DeleteRegKey HKCU "${LEGACY_REG_UNINSTALL}"
  DeleteRegKey HKCU "${LEGACY_REG_APP}"
!macroend

Function .onInit
  SetRegView 64
FunctionEnd

Function un.onInit
  SetRegView 64
  ; 优先读安装时写的 InstallLocation；读不到时用卸载器所在目录兜底
  ReadRegStr $INSTDIR HKCU "${REG_APP}" "InstallLocation"
  ${If} $INSTDIR == ""
    StrCpy $INSTDIR $EXEDIR
  ${EndIf}
FunctionEnd

Section "Install"
  !insertmacro STOP_APP
  !insertmacro CLEAN_LEGACY

  StrCpy $R1 "0"
  ; 清理上次异常中断遗留的备份
  RMDir /r "$INSTDIR.prev"

  ; 升级：已有旧安装时先改名备份，成功后再删；失败则恢复
  IfFileExists "$INSTDIR\${APP_EXE}" 0 check_leftover
    ClearErrors
    Rename "$INSTDIR" "$INSTDIR.prev"
    IfErrors 0 backup_ok
    DetailPrint "旧版本文件仍被占用，尝试就地覆盖升级（无目录备份）"
    Goto do_extract
  backup_ok:
    StrCpy $R1 "1"
    Goto do_extract

check_leftover:
  ; 没有主程序的半截目录：仅当含我们的卸载器时清理
  IfFileExists "$INSTDIR\${UNINSTALL_NAME}" 0 do_extract
    RMDir /r "$INSTDIR"

do_extract:
  SetOutPath "$INSTDIR"
  ClearErrors
  File /nonfatal /r "${STAGE_DIR}\*"
  IfErrors extract_failed

  ; 解压成功：删除旧版备份
  ${If} $R1 == "1"
    RMDir /r "$INSTDIR.prev"
  ${EndIf}
  Goto write_meta

extract_failed:
  DetailPrint "写入安装文件失败，正在回滚到旧版本..."
  RMDir /r "$INSTDIR"
  ${If} $R1 == "1"
    Rename "$INSTDIR.prev" "$INSTDIR"
  ${EndIf}
  IfSilent +2
  MessageBox MB_ICONSTOP "安装失败，已回滚到之前版本。请关闭占用文件的程序后重试。"
  Abort

write_meta:
  WriteUninstaller "$INSTDIR\${UNINSTALL_NAME}"

  WriteRegStr HKCU "${REG_APP}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${REG_APP}" "Version" "${VERSION}"

  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${REG_UNINSTALL}" "Publisher" "ColaNasOs"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayIcon" "$INSTDIR\resources\icon.ico"
  WriteRegStr HKCU "${REG_UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${REG_UNINSTALL}" "UninstallString" '"$INSTDIR\${UNINSTALL_NAME}"'
  WriteRegStr HKCU "${REG_UNINSTALL}" "QuietUninstallString" '"$INSTDIR\${UNINSTALL_NAME}" /S'
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\resources\icon.ico" 0
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\resources\icon.ico" 0
SectionEnd

Section "Uninstall"
  !insertmacro STOP_APP

  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  ; 清理自启项（本产品 / 旧 `_Rust` 过渡名 / 旧 Electron 过渡名）
  DeleteRegValue HKCU "${RUN_KEY}" "${RUN_VALUE}"
  DeleteRegValue HKCU "${RUN_KEY}" "${LEGACY_RUN_VALUE}"
  DeleteRegValue HKCU "${RUN_KEY}" "${RUN_LEGACY}"

  DeleteRegKey HKCU "${REG_UNINSTALL}"
  DeleteRegKey HKCU "${REG_APP}"

  ; 保留 %APPDATA%\colanas_os_server 数据目录与日志
  RMDir /r "$INSTDIR"
  RMDir /r "$INSTDIR.prev"
SectionEnd