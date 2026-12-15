### Changed

- Launcher updates install into the folder the launcher is running from, even after the folder has been moved. If you moved the folder before this fix, install this version once by hand; later updates follow the running folder. (#324)
- The Diablo II: Resurrected folder is accepted when the launcher itself is stored inside it, and the play button no longer shows "Playing..." while only the launcher runs from that folder. (#324)
- Closing the window now quits the launcher by default instead of leaving it in the tray. **Settings → Launcher → Keep running in the tray** restores the old behaviour. (#324)
- Portable mode: `portable.txt` next to the launcher keeps settings, logs, WebView2 data and temporary files in `portable-data` beside it. Releases now include `Project Resurrected_<version>_x64-portable.zip` alongside the setup executable. (#324)
