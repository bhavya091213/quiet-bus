; Quietbus installer for Windows 11 x64. Run build-installer.ps1, not this file.
;
; build-installer.ps1 passes these in:
;   APP_EXE       the finished program
;   APP_ICON      the icon
;   LICENSE_FILE  the project licence
;   NOTICES_FILE  the licences of the libraries, from notices.ps1
;   RUST_NOTICES_FILE  the licences of Rust's standard library
;   VERSION       for people, such as 0.1.0-beta.1
;   VERSION_QUAD  for Windows, such as 0.1.0.0
;   OUT_FILE      the installer to write
;   SIGN_SHELL    optional: the PowerShell that runs sign.ps1 on the uninstaller

Unicode true
; zlib keeps the CPL-licensed LZMA code out of the installer.
SetCompressor /SOLID zlib
RequestExecutionLevel user
ManifestSupportedOS Win10
ManifestDPIAware true
AllowSkipFiles off

!include LogicLib.nsh
!include MUI2.nsh
!include nsDialogs.nsh
!include StrFunc.nsh
!include WinVer.nsh
!include x64.nsh
${Using:StrFunc} StrLoc

; The installed name never changes, so an update always replaces the old program.
!define INSTALLED_EXE "Quietbus.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Quietbus"
!define PROJECT_URL "https://github.com/bhavya091213/quiet-bus"
!define CABLE_URL "https://vb-audio.com/Cable/"
!define EXIT_FAILED 2

Name "Quietbus"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Quietbus"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
BrandingText "Quietbus ${VERSION}"

VIProductVersion "${VERSION_QUAD}"
VIFileVersion "${VERSION_QUAD}"
VIAddVersionKey "ProductName" "Quietbus"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "Quietbus Setup"
VIAddVersionKey "LegalCopyright" "MIT licence"

!ifdef SIGN_SHELL
  !uninstfinalize '${SIGN_SHELL} -NoProfile -ExecutionPolicy Bypass -File "${__FILEDIR__}/sign.ps1" "%1"' = 0
!endif

!define MUI_ICON "${APP_ICON}"
!define MUI_UNICON "${APP_ICON}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
Page custom CablePage
!define MUI_FINISHPAGE_RUN "$INSTDIR\${INSTALLED_EXE}"
!insertmacro MUI_PAGE_FINISH

!define MUI_COMPONENTSPAGE_NODESC
!define MUI_COMPONENTSPAGE_TEXT_TOP "Your settings stay on this PC unless you tick them below."
!insertmacro MUI_UNPAGE_COMPONENTS
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; Stops while Quietbus is running: Windows does not let a running program be
; opened for writing.
!macro StopIfRunning
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${INSTALLED_EXE}"
      ${ExitDo}
    ${EndIf}
    ClearErrors
    FileOpen $0 "$INSTDIR\${INSTALLED_EXE}" a
    ${IfNot} ${Errors}
      FileClose $0
      ${ExitDo}
    ${EndIf}
    ${IfNot} ${Cmd} `MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Quietbus is running. Close it, then choose Retry." /SD IDCANCEL IDRETRY`
      SetErrorLevel ${EXIT_FAILED}
      Abort "Quietbus is still running. Nothing was changed."
    ${EndIf}
  ${Loop}
!macroend

Function .onInit
  ${IfNot} ${IsNativeAMD64}
  ${OrIfNot} ${AtLeastBuild} 22000
    MessageBox MB_OK|MB_ICONSTOP "Quietbus needs Windows 11 on an x64 PC." /SD IDOK
    SetErrorLevel ${EXIT_FAILED}
    Quit
  ${EndIf}
FunctionEnd

Section "Quietbus" SecApp
  !insertmacro StopIfRunning

  SetOutPath "$INSTDIR"
  File "/oname=${INSTALLED_EXE}" "${APP_EXE}"
  File "/oname=Quietbus.ico" "${APP_ICON}"
  File "/oname=LICENSE.txt" "${LICENSE_FILE}"
  File "/oname=THIRD-PARTY-NOTICES.txt" "${NOTICES_FILE}"
  File "/oname=RUST-NOTICES.html" "${RUST_NOTICES_FILE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Quietbus.lnk" "$INSTDIR\${INSTALLED_EXE}" "" "$INSTDIR\Quietbus.ico"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Quietbus"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\Quietbus.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Quietbus contributors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "${PROJECT_URL}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  SectionGetSize ${SecApp} $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

; Sets $0 to 1 if Windows lists a recording device from VB-Audio's cable, else 0.
; It asks waveInGetDevCapsW, which needs no rights and returns at most 31
; characters of a name: "CABLE Output (VB-Audio Virtual ". Voicemeeter's
; devices carry the VB-Audio name too, but are not a cable.
Function FindCable
  StrCpy $0 0
  System::Call 'winmm::waveInGetNumDevs() i .r1'
  ${While} $1 > 0
    IntOp $1 $1 - 1
    ; WAVEINCAPSW, 80 bytes. The name is the fourth field.
    System::Call '*(&i2, &i2, i, &w32, i, &i2, &i2) p .r2'
    System::Call 'winmm::waveInGetDevCapsW(p r1, p r2, i 80) i .r3'
    ${If} $3 == 0
      System::Call '*$2(&i2, &i2, i, &w32 .r4, i, &i2, &i2)'
      ${StrLoc} $5 $4 "VB-Audio" ">"
      ${StrLoc} $6 $4 "Voicemeeter" ">"
      ${If} $5 != ""
      ${AndIf} $6 == ""
        StrCpy $0 1
      ${EndIf}
    ${EndIf}
    System::Free $2
  ${EndWhile}
FunctionEnd

; Shown only when there is no cable. It opens a web page if the user clicks the
; link, and never downloads or starts VB-Audio's setup.
Function CablePage
  Call FindCable
  ${If} $0 == 1
    Abort
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "One more thing to install" "VB-CABLE was not found on this PC."
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ; Going back would run the installation again.
  GetDlgItem $0 $HWNDPARENT 3
  EnableWindow $0 0

  ${NSD_CreateLabel} 0 0 100% 36u "Quietbus sends your cleaned-up mic to Discord, Zoom and games through VB-CABLE. It is a separate donationware product from VB-Audio. This installer does not include it and will not install it."
  Pop $0
  ${NSD_CreateLink} 0 44u 100% 12u "Open VB-Audio's download page"
  Pop $0
  ${NSD_OnClick} $0 OpenCablePage
  ${NSD_CreateLabel} 0 64u 100% 40u "Follow the steps on that page. VB-CABLE's setup needs administrator rights and a restart. After that, open Quietbus."
  Pop $0
  nsDialogs::Show
FunctionEnd

Function OpenCablePage
  Pop $0
  ExecShell "open" "${CABLE_URL}"
FunctionEnd

Section "un.Quietbus"
  SectionIn RO
  !insertmacro StopIfRunning

  ; Only files this installer made. A folder with anything else in it stays.
  Delete "$INSTDIR\${INSTALLED_EXE}"
  Delete "$INSTDIR\Quietbus.ico"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.txt"
  Delete "$INSTDIR\RUST-NOTICES.html"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Quietbus.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd

; Off unless the user ticks it, so a silent uninstall always keeps the settings.
Section /o "un.Delete my Quietbus settings"
  ${If} $APPDATA != ""
    RMDir /r "$APPDATA\Quietbus"
  ${EndIf}
SectionEnd
