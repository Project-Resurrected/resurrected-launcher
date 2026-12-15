# 0005 — Portable mode uses `portable-data` and a manual updater

## Status

Accepted.

## Context

Some players keep the launcher on a USB drive or in a folder they copy between PCs. The normal build writes preferences, logs, the WebView2 profile and temporary files under `%LOCALAPPDATA%`, and the signed updater replaces the installed NSIS copy. Neither suits a copy that must stay self-contained.

## Decision

A file named `portable.txt` next to the executable switches the launcher to portable mode. Every launcher-owned write goes below `portable-data\` in the same folder:

```
portable-data\
  state\      preferences, installed-release records, log
  data\       first-close marker, window position, launcher-owned data
  webview\    WebView2 user data
  temp\       TEMP/TMP for the launcher and its children
```

The folder is `portable-data`, not `data`, so a launcher placed in a Diablo II: Resurrected root cannot collide with the game's `data` folder.

If the folder cannot be created, the launcher shows a native error naming it and exits. It never falls back to Local or Roaming.

Portable mode also:

- skips the first-close Windows notification, because it registers an AppUserModelID;
- disables and refuses **Start with Windows**, because that writes a Run registry value;
- disables the signed self-updater and shows a **Portable build** row saying updates are manual instead.

`portable.txt` and the `portable-data` rules are included in the `Project Resurrected_<version>_x64-portable.zip` release asset. The installed `setup.exe` does not create `portable.txt`.

## Consequences

- Portable copies update manually by replacing the extracted files. This is deliberate: replacing a running executable from itself is not reliable, and a partial portable update is worse than a manual one.
- Deleting `portable.txt` returns the copy to the normal per-user data location; portable data is not migrated.
- The portable zip must include the executable, the bundled `resources\` tree and `portable.txt`; the release workflow fails if any is missing.
- WebView2 must be installed on the PC. The portable zip does not install it.
