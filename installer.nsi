!ifndef VERSION
!define VERSION "0.6.0"
!endif

!define APP_NAME "Desknote"
Unicode true
Name "${APP_NAME} ${VERSION}"
OutFile "target\release\bundle\Desknote_${VERSION}_x64-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Desknote"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!define MUI_ICON "..\app\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\app\src-tauri\icons\icon.ico"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Section "Desknote" SEC01
  SetOutPath "$INSTDIR"
  File "/oname=Desknote.exe" "target\release\desknote-native.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortCut "$SMPROGRAMS\Desknote.lnk" "$INSTDIR\Desknote.exe"
  CreateShortCut "$DESKTOP\Desknote.lnk" "$INSTDIR\Desknote.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "Publisher" "Desknote"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "DisplayIcon" "$INSTDIR\Desknote.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\Desknote.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Desknote.lnk"
  Delete "$DESKTOP\Desknote.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DesknoteNative"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Desknote"
SectionEnd
