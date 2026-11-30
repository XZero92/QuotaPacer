!macro NSIS_HOOK_PREUNINSTALL
  ; Restore any managed Claude statusLine entries and remove the user-scoped bridge copy.
  ${If} $UpdateMode <> 1
    IfFileExists "$LOCALAPPDATA\QuotaPacer\bin\quotapacer-bridge.exe" 0 +3
      nsExec::ExecToLog '"$LOCALAPPDATA\QuotaPacer\bin\quotapacer-bridge.exe" statusline --restore-all'
      Delete "$LOCALAPPDATA\QuotaPacer\bin\quotapacer-bridge.exe"
    RMDir "$LOCALAPPDATA\QuotaPacer\bin"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Tauri removes the Run entry itself. Remove Windows' separate startup
  ; approval state as well so uninstalling does not leave a stale login item.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
  ${EndIf}
!macroend
