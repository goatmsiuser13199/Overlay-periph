!macro NSIS_HOOK_POSTINSTALL
  CreateShortcut "$DESKTOP\Periph.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Periph" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Delete "$DESKTOP\Periph.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Periph"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "Periph"
!macroend
