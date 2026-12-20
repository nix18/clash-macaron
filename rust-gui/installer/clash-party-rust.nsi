; Clash Macaron - Windows Unicode NSIS Installer Script
; Usage:
;   makensis /NOCD /DVERSION=2.0.5.12 /DDIST_DIR=C:\path\to\stage /DOUT_FILE=C:\path\to\setup.exe /DARCH=x64 rust-gui\installer\clash-party-rust.nsi

Unicode True

!ifndef VERSION
  !define VERSION "2.0.5.12"
!endif

!ifndef ARCH
  !define ARCH "x64"
!endif

!ifndef DIST_DIR
  !define DIST_DIR "${__FILEDIR__}\..\..\dist\stage-win-${ARCH}"
!endif

!ifndef OUT_FILE
  !define OUT_FILE "${__FILEDIR__}\..\..\dist\clash-macaron-windows-${VERSION}-${ARCH}-setup.exe"
!endif

!define APP_NAME "Clash Macaron"
!define APP_DISPLAY_NAME "Clash Macaron"
!define APP_EXE "clash-macaron.exe"
!define UNINSTALL_EXE "Uninstall Clash Macaron.exe"
!define INSTALL_REG_KEY "Software\ClashMacaron"
!define UNINSTALL_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ClashMacaron"
!define APP_PUBLISHER "Clash Macaron Contributors"
!define APP_URL "https://github.com/nix18/clash-macaron"

Name "${APP_DISPLAY_NAME} ${VERSION}"
OutFile "${OUT_FILE}"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

!if "${ARCH}" == "ia32"
  InstallDir "$PROGRAMFILES\Clash Macaron"
!else
  InstallDir "$PROGRAMFILES64\Clash Macaron"
!endif
InstallDirRegKey HKLM "${INSTALL_REG_KEY}" "Install_Dir"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

!define MUI_ABORTWARNING
!define MUI_ICON "${__FILEDIR__}\..\assets\icons\installerIcon.ico"
!define MUI_UNICON "${__FILEDIR__}\..\assets\icons\icon.ico"

; Finish page options: launch Clash Macaron after setup completes
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Run ${APP_NAME}"

; Installer Wizard Pages
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; Uninstaller Wizard Pages
!insertmacro MUI_UNPAGE_WELCOME
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

; Languages (must be loaded before VIAddVersionKey)
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; Four-part Windows PE Version Info (e.g. 2.0.5.12)
VIProductVersion "${VERSION}"
VIFileVersion "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "${APP_DISPLAY_NAME}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "Clash Macaron Setup"
VIAddVersionKey /LANG=${LANG_ENGLISH} "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "GPL-3.0-only"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "ProductName" "${APP_DISPLAY_NAME}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "FileDescription" "Clash Macaron 安装程序"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "LegalCopyright" "GPL-3.0-only"

Function .onInit
!if "${ARCH}" != "ia32"
  SetRegView 64
  ${If} $INSTDIR == "$PROGRAMFILES64\Clash Macaron"
    ReadRegStr $0 HKLM "${INSTALL_REG_KEY}" "Install_Dir"
    ${If} $0 != ""
      StrCpy $INSTDIR $0
    ${EndIf}
  ${EndIf}
!else
  ${If} $INSTDIR == "$PROGRAMFILES\Clash Macaron"
    ReadRegStr $0 HKLM "${INSTALL_REG_KEY}" "Install_Dir"
    ${If} $0 != ""
      StrCpy $INSTDIR $0
    ${EndIf}
  ${EndIf}
!endif
FunctionEnd

Function .onInstSuccess
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "--force-run" $1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${APP_EXE}" --replace-running'
    Return
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "--updated" $1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${APP_EXE}" --replace-running'
  ${EndIf}
FunctionEnd

Function un.onInit
!if "${ARCH}" != "ia32"
  SetRegView 64
!endif
FunctionEnd

!macro STOP_RUNNING_PROCESSES
  DetailPrint "Stopping running Clash Macaron / legacy Clash Party / Mihomo processes if active..."
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "${APP_EXE}"`
  Pop $0
  ; Also stop legacy v2.0.5.5 executable for seamless upgrades
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "clash-party.exe"`
  Pop $0
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "mihomo.exe"`
  Pop $0
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "clash-rs.exe"`
  Pop $0
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "mihomo-alpha.exe"`
  Pop $0
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "mihomo-smart.exe"`
  Pop $0
  nsExec::Exec `"$SYSDIR\taskkill.exe" /F /IM "mihomo-specific.exe"`
  Pop $0
  Sleep 300
!macroend

Section "Clash Macaron Core & Native GUI" SecMain
  SectionIn RO
  SetShellVarContext all

  !insertmacro STOP_RUNNING_PROCESSES

  ; Install main Rust Native executable & license
  SetOutPath "$INSTDIR"
  File "${DIST_DIR}\${APP_EXE}"
  File /nonfatal "${DIST_DIR}\LICENSE"

  ; Install application icon resources
  CreateDirectory "$INSTDIR\resources"
  SetOutPath "$INSTDIR\resources"
  File /nonfatal "${DIST_DIR}\resources\*.ico"
  File /nonfatal "${DIST_DIR}\resources\*.png"

  ; Install Mihomo sidecar binaries (mandatory compile-time assertions)
  CreateDirectory "$INSTDIR\resources\sidecar"
  SetOutPath "$INSTDIR\resources\sidecar"
  File "${DIST_DIR}\resources\sidecar\mihomo.exe"
  File "${DIST_DIR}\resources\sidecar\clash-rs.exe"
  File "${DIST_DIR}\resources\sidecar\mihomo-smart.exe"
  File "${DIST_DIR}\resources\sidecar\mihomo-alpha.exe"

  ; Install core GeoIP/GeoSite/MMDB/ASN resource files (mandatory compile-time assertions)
  CreateDirectory "$INSTDIR\resources\files"
  SetOutPath "$INSTDIR\resources\files"
  File "${DIST_DIR}\resources\files\country.mmdb"
  File "${DIST_DIR}\resources\files\geoip.metadb"
  File "${DIST_DIR}\resources\files\geosite.dat"
  File "${DIST_DIR}\resources\files\geoip.dat"
  File "${DIST_DIR}\resources\files\ASN.mmdb"

  ; Installed edition MUST NOT contain a PORTABLE marker file so that it uses
  ; %APPDATA%\mihomo-party seamlessly alongside the upstream Electron edition.
  Delete "$INSTDIR\PORTABLE"

  ; Restore working directory to $INSTDIR before creating shortcuts
  SetOutPath "$INSTDIR"

  ; Write Uninstaller
  WriteUninstaller "$INSTDIR\${UNINSTALL_EXE}"

  ; Create isolated Start Menu & Desktop shortcuts ("Clash Macaron.lnk")
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Clash Macaron.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\${UNINSTALL_EXE}" "" "$INSTDIR\${UNINSTALL_EXE}" 0
  CreateShortCut "$DESKTOP\Clash Macaron.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0

  ; Register clash://, mihomo:// and clash-macaron:// deep-link URI schemes
  WriteRegStr HKCR "clash" "" "URL:Clash Macaron Protocol"
  WriteRegStr HKCR "clash" "URL Protocol" ""
  WriteRegStr HKCR "clash\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCR "clash\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  WriteRegStr HKCR "mihomo" "" "URL:Mihomo Protocol"
  WriteRegStr HKCR "mihomo" "URL Protocol" ""
  WriteRegStr HKCR "mihomo\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCR "mihomo\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  WriteRegStr HKCR "clash-macaron" "" "URL:Clash Macaron Protocol"
  WriteRegStr HKCR "clash-macaron" "URL Protocol" ""
  WriteRegStr HKCR "clash-macaron\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCR "clash-macaron\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  ; Compute installed size in KB for Windows Installed Apps
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  ; Persist isolated installation path & Windows Uninstall Registry metadata (${VERSION})
  WriteRegStr HKLM "${INSTALL_REG_KEY}" "Install_Dir" "$INSTDIR"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "DisplayName" "${APP_DISPLAY_NAME}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "UninstallString" '"$INSTDIR\${UNINSTALL_EXE}"'
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALL_EXE}" /S'
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "EstimatedSize" "$0"
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext all

  !insertmacro STOP_RUNNING_PROCESSES

  ; Precisely remove installed program binaries & bundled resources
  ; Never use RMDir /r on $INSTDIR or $INSTDIR\resources to protect foreign files (e.g. app.asar)
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\${UNINSTALL_EXE}"
  RMDir /r "$INSTDIR\resources\sidecar"
  RMDir /r "$INSTDIR\resources\files"
  Delete "$INSTDIR\resources\*.ico"
  Delete "$INSTDIR\resources\*.png"
  RMDir "$INSTDIR\resources"

  ; Release uninstaller working directory handle before removing $INSTDIR
  SetOutPath "$TEMP"
  RMDir "$INSTDIR"

  ; Remove Start Menu & Desktop shortcuts
  Delete "$DESKTOP\Clash Macaron.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  ; Remove isolated install/uninstall registry keys & protocol handlers
  DeleteRegKey HKLM "${INSTALL_REG_KEY}"
  DeleteRegKey HKLM "${UNINSTALL_REG_KEY}"
  DeleteRegKey HKCR "clash"
  DeleteRegKey HKCR "mihomo"
  DeleteRegKey HKCR "clash-macaron"

  ; Preserve user configuration data in %APPDATA%\mihomo-party by default
  DetailPrint "User profiles and settings in %APPDATA%\mihomo-party have been preserved."
SectionEnd
