; Vigil NSIS installer (per-user, unsigned).
; Expects /DVERSION=<semver> /DSOURCE_DIR=<staged folder> /DOUT_FILE=<installer.exe>
Unicode true
ManifestDPIAware true
RequestExecutionLevel user

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "..\..\dist\windows\Vigil"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\..\dist\windows\vigil-setup.exe"
!endif
OutFile "${OUTFILE}"
Name "Vigil ${VERSION}"
InstallDir "$LOCALAPPDATA\Vigil"
InstallDirRegKey HKCU "Software\Vigil" "InstallDir"
BrandingText "Vigil ${VERSION}"

!include "MUI2.nsh"
!define MUI_ICON "${SOURCE_DIR}\icon.ico"
!define MUI_UNICON "${SOURCE_DIR}\icon.ico"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\vigil.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Vigil" SecMain
  SetOutPath "$INSTDIR"
  File "${SOURCE_DIR}\vigil.exe"
  File "${SOURCE_DIR}\vigil-backtest.exe"
  File "${SOURCE_DIR}\icon.ico"
  File /r "${SOURCE_DIR}\icons"
  WriteRegStr HKCU "Software\Vigil" "InstallDir" "$INSTDIR"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Vigil"
  CreateShortcut "$SMPROGRAMS\Vigil\Vigil.lnk" "$INSTDIR\vigil.exe" "" "$INSTDIR\icon.ico" 0
  CreateShortcut "$DESKTOP\Vigil.lnk" "$INSTDIR\vigil.exe" "" "$INSTDIR\icon.ico" 0

  ; Uninstall entry (no PATH changes).
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "DisplayName" "Vigil"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "Publisher" "Marcelo Salvador"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "DisplayIcon" "$INSTDIR\icon.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "NoModify" "1"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil" "NoRepair" "1"
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\Vigil.lnk"
  Delete "$SMPROGRAMS\Vigil\Vigil.lnk"
  RMDir "$SMPROGRAMS\Vigil"
  Delete "$INSTDIR\vigil.exe"
  Delete "$INSTDIR\vigil-backtest.exe"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\uninstall.exe"
  RMDir /r "$INSTDIR\icons"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vigil"
  DeleteRegKey HKCU "Software\Vigil"
SectionEnd
