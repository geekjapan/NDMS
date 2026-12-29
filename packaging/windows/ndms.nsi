; SPDX-License-Identifier: AGPL-3.0-only
Unicode true
!if /FileExists "${NSISDIR}\Stubs\lzma_solid-amd64-unicode"
    Target amd64-unicode
!endif
!include FileFunc.nsh
Name "NDMS ${VERSION}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\NDMS"
RequestExecutionLevel user
SetCompressor /SOLID lzma
SetOverwrite off

Page instfiles

Section "NDMS"
    ${GetParameters} $0
    StrCmp $0 "/S /NDMS-STAGE" stage
    StrCmp $0 "" fresh
    StrCmp $0 "/S" fresh refuse
  fresh:
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\NDMS"
    IfFileExists "$SMPROGRAMS\NDMS.lnk" refuse copy
  stage:
    StrCpy $INSTDIR "$EXEDIR\NDMS"
  copy:
    IfFileExists "$INSTDIR" refuse
    IfFileExists "$INSTDIR\*.*" refuse
    ClearErrors
    SetOutPath "$INSTDIR"
    IfErrors refuse
    File /r "${STAGE}\*"
    IfErrors refuse
    StrCmp $0 "/S /NDMS-STAGE" done
    CreateShortCut "$SMPROGRAMS\NDMS.lnk" "$INSTDIR\ndms-desktop.exe"
    Goto done
  refuse:
    MessageBox MB_ICONSTOP "Cannot install NDMS here. Use the installed app to update or choose a clean profile." /SD IDOK
    SetErrorLevel 1
    Abort
  done:
SectionEnd
