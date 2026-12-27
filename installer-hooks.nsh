; Extra clean-up when Harbor is uninstalled: things the app registered for itself.
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Harbor"
  DeleteRegKey HKCU "Software\Classes\AppUserModelId\io.github.re603.harbor"
  Delete "$APPDATA\Microsoft\Windows\SendTo\Harbor - *.lnk"
  ${If} $DeleteAppDataCheckboxState = 1
    RMDir /r "$APPDATA\Harbor"
  ${EndIf}
!macroend
