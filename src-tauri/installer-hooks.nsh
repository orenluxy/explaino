; NSIS hooks (Tauri bundle.windows.nsis.installerHooks). Owner: installer lane (I1).
; Measured on Windows CI: after a silent uninstall Tauri leaves HKCU\Software\<manufacturer>\<product>
; (value = the install dir). The install smoke fails on it. Remove the product key, then the manufacturer
; key only if empty (so anything else under it survives).
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\${MANUFACTURER}\${PRODUCTNAME}"
  DeleteRegKey /ifempty HKCU "Software\${MANUFACTURER}"
!macroend

; "Also delete my data" (task I1). Tauri 2.13's own uninstaller already shows an UNCHECKED-by-default
; "Delete the application data" checkbox and honors `/DELETEAPPDATA` (also in /S mode). When set it removes
; $APPDATA\${BUNDLEID} and $LOCALAPPDATA\${BUNDLEID}. A plain `/S` keeps data (asserted by the CI smoke).
; Nothing more is deleted here on purpose: the settings and history crates take their folder from the caller
; (no fixed name exists in code yet). If the app ever stores data outside <bundle id>, add it in
; NSIS_HOOK_POSTUNINSTALL inside `${If} $DeleteAppDataCheckboxState = 1`.
; TODO (not implemented, needs app code that does not exist yet): remove the Credential Manager entries
; on delete-data. Do not invent target names here; wire it to the same code path as the in-app "delete everything".
