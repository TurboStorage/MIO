; MapIO NSIS hooks (Tauri installerHooks).
;
; Optional PawnIO driver page. It is shown after the app files are installed (the NSIS_HOOK_PREFINISHPAGE
; point sits after the install page), unchecked by default. The PawnIO driver installer is not bundled.
; When the box is ticked, pawnio-download.ps1 fetches the pinned PawnIO 2.2.0 setup from its official GitHub
; release, checks the SHA-256 and the namazso Authenticode signature, and only then the setup runs silently:
; PawnIO_setup.exe -install -silent (flags as listed in winget's namazso.PawnIO manifest).
; Exit 0 = installed; 3010 = installed, restart needed. Any other result, including no network, runs nothing.
; Silent (/S) and passive (/P) installs skip the page, so nothing runs unattended.
;
; The PawnIO driver is shared by other tools, so uninstalling MapIO does NOT remove it.

!include "nsDialogs.nsh"
!include "LogicLib.nsh"

!define MAPIO_PAWNIO_FETCH "${__FILEDIR__}\pawnio-download.ps1"
!define MAPIO_PAWNIO_LOG "pawnio-install.log"

Var MapIOPawnIOCheckbox
Var MapIOPawnIOChoice

Function MapIOPawnIOIsInstalled
  ; Returns "1" in $0 if the PawnIO device object already exists (same check as PawnHandle::open in Rust).
  ExecWait 'powershell.exe -NoProfile -NonInteractive -Command "try { [IO.File]::Open(\"\\.\GLOBALROOT\Device\PawnIO\", \"Open\", \"Read\", \"ReadWrite\").Dispose(); exit 0 } catch { exit 1 }"' $0
  ${If} $0 == 0
    StrCpy $0 "1"
  ${Else}
    StrCpy $0 "0"
  ${EndIf}
FunctionEnd

Function MapIOPawnIOPage
  ; The template's passive-mode flag is declared after this hook is included, so it is unknown here
  ; (makensis warning 6000). Read the /P switch from the command line instead.
  ${If} ${Silent}
    Abort
  ${EndIf}
  ${GetParameters} $0
  ${GetOptions} $0 "/P" $1
  ${IfNot} ${Errors}
    Abort
  ${EndIf}

  Call MapIOPawnIOIsInstalled
  ${If} $0 == "1"
    Abort
  ${EndIf}

  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0 0 100% 40u "MapIO works without the PawnIO driver. The driver lets MapIO read CPU and memory sensors. PawnIO is a shared system driver, so it stays installed if you uninstall MapIO. To add it later, run this installer again and tick the PawnIO box. Ticking it downloads PawnIO 2.2.0 from its official GitHub release, so this needs internet access."
  Pop $0

  ${NSD_CreateCheckbox} 0 52u 100% 12u "Install PawnIO driver (optional: lets MapIO read CPU and memory sensors)"
  Pop $MapIOPawnIOCheckbox
  ; Unchecked by default: the checkbox is never set here.

  nsDialogs::Show
FunctionEnd

Function MapIOPawnIOLeave
  ${NSD_GetState} $MapIOPawnIOCheckbox $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $MapIOPawnIOChoice 1
    Call MapIOInstallPawnIO
  ${Else}
    StrCpy $MapIOPawnIOChoice 0
  ${EndIf}
FunctionEnd

Function MapIOInstallPawnIO
  ; Everything runs from a folder under $INSTDIR, which only administrators can write. Never TEMP or PLUGINSDIR.
  SetOutPath "$INSTDIR\pawnio"
  File "${MAPIO_PAWNIO_FETCH}"

  ; Download, SHA-256 and signature checks; exit 0 only when the verified setup is in place.
  ExecWait 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\pawnio\pawnio-download.ps1" -LogPath "$INSTDIR\${MAPIO_PAWNIO_LOG}" -Dest "$INSTDIR\pawnio\PawnIO_setup.exe"' $0
  ${If} $0 != 0
    FileOpen $1 "$INSTDIR\${MAPIO_PAWNIO_LOG}" a
    FileWrite $1 "PawnIO driver: not installed; check result $0. Nothing was run.$\r$\n"
    FileClose $1
    RMDir /r "$INSTDIR\pawnio"
    MessageBox MB_OK|MB_ICONEXCLAMATION "The PawnIO driver was not installed (check result $0; see ${MAPIO_PAWNIO_LOG} in the install folder). MapIO still works without it. Check your internet connection and run this installer again to retry."
    Return
  ${EndIf}

  ExecWait '"$INSTDIR\pawnio\PawnIO_setup.exe" -install -silent' $1
  RMDir /r "$INSTDIR\pawnio"

  ${If} $1 == 0
    FileOpen $2 "$INSTDIR\${MAPIO_PAWNIO_LOG}" a
    FileWrite $2 "PawnIO driver: installed (exit 0).$\r$\n"
    FileClose $2
  ${ElseIf} $1 == 183
    FileOpen $2 "$INSTDIR\${MAPIO_PAWNIO_LOG}" a
    FileWrite $2 "PawnIO driver: already installed (exit 183).$\r$\n"
    FileClose $2
  ${ElseIf} $1 == 3010
    FileOpen $2 "$INSTDIR\${MAPIO_PAWNIO_LOG}" a
    FileWrite $2 "PawnIO driver: installed, restart needed (exit 3010).$\r$\n"
    FileClose $2
    MessageBox MB_OK|MB_ICONINFORMATION "PawnIO installed; restart needed. Restart Windows to finish the driver setup."
  ${Else}
    FileOpen $2 "$INSTDIR\${MAPIO_PAWNIO_LOG}" a
    FileWrite $2 "PawnIO driver: not installed (setup exit $1).$\r$\n"
    FileClose $2
    MessageBox MB_OK|MB_ICONEXCLAMATION "The PawnIO setup exited with code $1, so the driver was not installed. MapIO still works without it. See ${MAPIO_PAWNIO_LOG} in the install folder."
  ${EndIf}
FunctionEnd

!macro NSIS_HOOK_PREFINISHPAGE
  ; Every section and .onInit come after this point. The install folder stays under the key that 0.1.1 wrote,
  ; whatever maker name is shown, so an update finds an installation in any folder.
  !undef MANUPRODUCTKEY
  !undef MANUKEY
  !define MANUKEY "Software\eyesonflash"
  !define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
  Page custom MapIOPawnIOPage MapIOPawnIOLeave
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Older installers placed extra copies at the root. The current CLI lives
  ; under _up_\build-out. Clean only files in the registered install directory.
  ReadRegStr $0 SHCTX "${MANUPRODUCTKEY}" ""
  ReadRegStr $1 SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${If} $0 == $INSTDIR
  ${AndIf} $0 != ""
    ${If} $1 == "0.1.0"
    ${OrIf} $1 == "0.1.1"
      Delete "$INSTDIR\mapio-bench.exe"
      Delete "$INSTDIR\mapio-collector.exe"
      ${If} ${FileExists} "$INSTDIR\mapio-bench.exe"
      ${OrIf} ${FileExists} "$INSTDIR\mapio-collector.exe"
        IfSilent +2
        MessageBox MB_OK|MB_ICONSTOP "Close the old MapIO command-line tools and run setup again."
        SetErrorLevel 2
        Abort
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Only the install log this hook wrote; the PawnIO driver is left alone.
  Delete "$INSTDIR\${MAPIO_PAWNIO_LOG}"
!macroend
