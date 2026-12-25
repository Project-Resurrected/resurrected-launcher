; Windows caches icons by path: without this, shortcuts keep the previous version's
; icon after an update (#436). 0x08000000 is SHCNE_ASSOCCHANGED.
!macro NSIS_HOOK_POSTINSTALL
  System::Call "shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)"
!macroend
