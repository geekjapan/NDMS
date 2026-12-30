; SPDX-License-Identifier: AGPL-3.0-only
; FILES is written by tools/package/windows_setup.py. The one list of staged files both
; installs and removes, so nothing else in the folder is ever deleted.
Unicode true
!if /FileExists "${NSISDIR}\Stubs\lzma_solid-amd64-unicode"
    Target amd64-unicode
!endif
!include FileFunc.nsh
!include LogicLib.nsh
!include "${FILES}"
!define UNINSTALLER "Uninstall.exe"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\NDMS"
Name "NDMS ${VERSION}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\NDMS"
RequestExecutionLevel user
SetCompressor /SOLID lzma
SetOverwrite off

Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

; A program that runs denies writing. $2 names it.
!macro CHECK_CLOSED NAME
    ${If} ${FileExists} "$INSTDIR\${NAME}"
        ClearErrors
        FileOpen $1 "$INSTDIR\${NAME}" a
        ${If} ${Errors}
            StrCpy $2 "${NAME}"
        ${Else}
            FileClose $1
        ${EndIf}
    ${EndIf}
!macroend

; The earlier version is gone by now. A file that still has this name is the user's: keep it.
!macro PUT FOLDER NAME
    ${If} ${FileExists} "$INSTDIR${FOLDER}\${NAME}"
        Rename "$INSTDIR${FOLDER}\${NAME}" "$INSTDIR${FOLDER}\${NAME}.ndms-kept"
    ${EndIf}
    SetOutPath "$INSTDIR${FOLDER}"
    File "${STAGE}${FOLDER}\${NAME}"
!macroend

!macro TAKE FOLDER NAME
    Delete "$INSTDIR${FOLDER}\${NAME}"
!macroend

; Without /r this leaves a folder that still holds something.
!macro TAKE_FOLDER FOLDER
    RMDir "$INSTDIR${FOLDER}"
!macroend

Section "NDMS"
    ${GetParameters} $0
    ${If} $0 == "/S /NDMS-STAGE"
        ; The app's own updater asks for a new folder beside its copy of this setup.
        StrCpy $INSTDIR "$EXEDIR\NDMS"
        IfFileExists "$INSTDIR" refuse
        IfFileExists "$INSTDIR\*.*" refuse
    ${ElseIf} $0 == ""
    ${OrIf} $0 == "/S"
        StrCpy $INSTDIR "$LOCALAPPDATA\Programs\NDMS"
        ${If} ${FileExists} "$INSTDIR\${UNINSTALLER}"
            StrCpy $2 ""
            !insertmacro NDMS_PROGRAMS CHECK_CLOSED
            StrCmp $2 "" 0 running
            ; _?= runs it in place, so that ExecWait waits for the removal itself.
            ClearErrors
            ExecWait '"$INSTDIR\${UNINSTALLER}" /S /NDMS-UPGRADE _?=$INSTDIR' $1
            IfErrors failed
            StrCmp $1 0 0 failed
        ${ElseIf} ${FileExists} "$INSTDIR\ndms-desktop.exe"
        ${OrIf} ${FileExists} "$INSTDIR\licenses\package.json"
            ; An install without an uninstaller does not say which files are its own.
            Goto unknown
        ${EndIf}
    ${Else}
        Goto refuse
    ${EndIf}

    ClearErrors
    SetOutPath "$INSTDIR"
    ; First, so that a setup that breaks off can be removed or run again.
    ${If} ${FileExists} "$INSTDIR\${UNINSTALLER}"
        Delete "$INSTDIR\${UNINSTALLER}"
    ${EndIf}
    WriteUninstaller "$INSTDIR\${UNINSTALLER}"
    !insertmacro NDMS_FILES PUT
    IfErrors failed
    StrCmp $0 "/S /NDMS-STAGE" done

    ; A shortcut that is already there may be the user's own. The key tells whose it is.
    ${IfNot} ${FileExists} "$SMPROGRAMS\NDMS.lnk"
        SetOutPath "$INSTDIR"
        CreateShortCut "$SMPROGRAMS\NDMS.lnk" "$INSTDIR\ndms-desktop.exe"
        WriteRegDWORD HKCU "${KEY}" "NdmsShortcut" 1
    ${EndIf}
    ; No DisplayVersion: the app also updates itself without this setup.
    WriteRegStr HKCU "${KEY}" "DisplayName" "NDMS"
    WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\ndms-desktop.exe"
    WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\${UNINSTALLER}"'
    WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALLER}" /S'
    WriteRegDWORD HKCU "${KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
    Goto done
  running:
    MessageBox MB_ICONSTOP "NDMS is running ($2). Quit it and start this setup again." /SD IDOK
    SetErrorLevel 1
    Abort
  failed:
    MessageBox MB_ICONSTOP "NDMS was not installed completely. Start this setup again. Your own files are unchanged." /SD IDOK
    SetErrorLevel 1
    Abort
  refuse:
    MessageBox MB_ICONSTOP "Cannot install NDMS here." /SD IDOK
    SetErrorLevel 1
    Abort
  unknown:
    MessageBox MB_ICONSTOP "An NDMS without ${UNINSTALLER} is in $INSTDIR. Move your own files out of that folder, delete it and start this setup again." /SD IDOK
    SetErrorLevel 1
    Abort
  done:
SectionEnd

Section "Uninstall"
    ; The app's updater keeps an earlier version with its uninstaller. It is not the install.
    StrCmp $INSTDIR "$LOCALAPPDATA\Programs\NDMS" 0 refuse
    StrCpy $2 ""
    !insertmacro NDMS_PROGRAMS CHECK_CLOSED
    StrCmp $2 "" 0 running

    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/NDMS-UPGRADE" $1
    ${If} ${Errors}
        StrCpy $3 "remove"
    ${Else}
        StrCpy $3 "upgrade"
    ${EndIf}

    ; The working folder cannot be removed.
    SetOutPath "$TEMP"
    ClearErrors
    !insertmacro NDMS_FILES TAKE
    IfErrors failed
    !insertmacro NDMS_FOLDERS TAKE_FOLDER
    StrCmp $3 "upgrade" done
    Delete "$INSTDIR\${UNINSTALLER}"
    RMDir "$INSTDIR"
    ReadRegDWORD $1 HKCU "${KEY}" "NdmsShortcut"
    ${If} $1 == 1
        Delete "$SMPROGRAMS\NDMS.lnk"
    ${EndIf}
    DeleteRegKey HKCU "${KEY}"
    ${If} ${FileExists} "$INSTDIR\*.*"
        MessageBox MB_ICONINFORMATION "NDMS is removed. Files that it did not install are still in $INSTDIR." /SD IDOK
    ${EndIf}
    Goto done
  running:
    MessageBox MB_ICONSTOP "NDMS is running ($2). Quit it and remove it again." /SD IDOK
    SetErrorLevel 1
    Abort
  failed:
    MessageBox MB_ICONSTOP "Some files of NDMS could not be removed. Quit every program that uses them and try again." /SD IDOK
    SetErrorLevel 1
    Abort
  refuse:
    MessageBox MB_ICONSTOP "This is a copy that an update kept. Remove NDMS from the Windows settings." /SD IDOK
    SetErrorLevel 1
    Abort
  done:
SectionEnd
