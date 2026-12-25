; SPDX-License-Identifier: AGPL-3.0-only
Unicode true
Name "NDMS ${VERSION}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\NDMS"
RequestExecutionLevel user
SetCompressor /SOLID lzma

Page instfiles

Section "NDMS"
    IfFileExists "$INSTDIR\*.*" 0 copy
    MessageBox MB_ICONSTOP "Choose a clean profile. The NDMS installation directory already contains files."
    Abort
  copy:
    SetOutPath "$INSTDIR"
    File /r "${STAGE}\*"
    CreateShortCut "$SMPROGRAMS\NDMS.lnk" "$INSTDIR\ndms-desktop.exe"
SectionEnd
