Project Resurrected launcher — portable copy

Run resurrected-launcher.exe from this folder. portable.txt keeps every launcher
write inside portable-data\ in this same folder:

  state\   settings, logs, installed-release records
  data\    first-close marker, notice image and window position
  webview\ WebView2 profile
  temp\    temporary download and extraction files

Updates are manual: download a newer portable zip, quit the launcher, and replace
the files in this folder. Your portable-data\ folder can stay.

Microsoft WebView2 must be installed. Windows 10 and 11 normally include it; if
the launcher does not start, install the Evergreen WebView2 Runtime from
https://developer.microsoft.com/microsoft-edge/webview2/

Start with Windows is disabled in portable mode, because it writes to the registry.

Delete portable.txt to use the normal per-user data folder instead. The portable
data is not moved automatically.
