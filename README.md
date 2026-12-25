<p align="center">
  <img src="docs/images/readme-banner.png" alt="Resurrected Launcher" width="100%">
</p>

<h3 align="center">Install, update and play Resurrected mods.</h3>

<p align="center">
  A single launcher for your Diablo II: Resurrected installation.
</p>

<p align="center">
  <a href="https://github.com/Project-Resurrected/resurrected-launcher/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Project-Resurrected/resurrected-launcher?style=flat-square&amp;color=B58A54&amp;labelColor=252127"></a>
  <a href="#requirements"><img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows-455F78?style=flat-square&amp;labelColor=252127"></a>
  <a href="https://github.com/Project-Resurrected/resurrected-launcher/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Project-Resurrected/resurrected-launcher/actions/workflows/ci.yml/badge.svg?branch=main"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-367C73?style=flat-square&amp;labelColor=252127"></a>
  <a href="https://discord.com/invite/KWGqVxmpDR"><img alt="Discord" src="https://img.shields.io/badge/-Discord-5865F2?style=flat&amp;logo=discord&amp;logoColor=white&amp;labelColor=222226"></a>
</p>

<p align="center">
  <strong><a href="https://github.com/Project-Resurrected/resurrected-launcher/releases/latest">Download launcher</a></strong>
  &nbsp;·&nbsp; <a href="https://projectd2r.com/">Website</a>
  &nbsp;·&nbsp; <a href="https://discord.com/invite/KWGqVxmpDR">Join Discord</a>
</p>

<p align="center">
  <a href="#products">Products</a> ·
  <a href="#features">Features</a> ·
  <a href="#requirements">Requirements</a> ·
  <a href="#troubleshooting">Troubleshooting</a> ·
  <a href="#build-from-source">Build from source</a>
</p>

---

## Products

- **[Project Diablo 2: Resurrected](https://projectd2r.com/)**: alpha, available now.
- **[Era of Destruction](https://projectd2r.com/09/)** (EOD): Lord of Destruction as it played in 1.09d.
- **[Resurrected Classic](https://projectd2r.com/classic/)**: Diablo II as it played in 1.06b, before the expansion.

PD2R and the other two need different D2RLoader versions, and one Diablo II: Resurrected folder holds one
D2RLoader. To play both, keep a second copy of the game folder and choose it under Settings → EOD or Classic.

## Features

- Installs and updates mods, and checks every download against published hashes.
- Keeps your saves, loot filters and settings. The launcher does not convert saves.
- Rolls back a failed or cancelled update.
- Repair restores missing or damaged mod files.
- Shows Patch Notes for each release, including the installed release offline.

## Download

Download `Project-Resurrected_<version>_x64-setup.exe` from the [Releases page](https://github.com/Project-Resurrected/resurrected-launcher/releases/latest) and run it.

- The installer installs for your user only. It needs no administrator rights.
- The installer needs an internet connection only if Microsoft WebView2 is missing from your PC.
- The installer is not Authenticode-signed. Windows SmartScreen may warn you. Choose **More info**, then **Run anyway**.

## Requirements

- Windows 10 (22H2) or Windows 11, 64-bit
- Your own Diablo II: Resurrected installation
- D2RLoader: [1.4](https://github.com/D2RLoader/D2RLoader/releases) for PD2R, or
  [1.3.1-beta](https://www.nexusmods.com/diablo2resurrected/mods/1119?tab=files&file_id=6442) (on Nexus Mods, under
  Old files) for EOD and Classic. The launcher tells you if it is missing or the wrong version, and its **Get D2RLoader** button opens the version you need.
- An internet connection to install and update.

## Updates

- The launcher updates itself.
- Back up your saves before you update. Use Settings → PD2R, EOD or Classic → Open folder.
- A new game version can still reject or change saves. Going back to an older version does not restore them.

## Troubleshooting

- **Game won't start or files look damaged:** open the **⋯** menu next to Play and choose **Repair**. Repair keeps your saves, loot filters and settings.
- **Still not working:** go to Settings → Troubleshooting → Export diagnostics. A review dialog shows the report before you save it. The report is saved to a file on your PC. Nothing is sent.

## Plugins

You can install plugins yourself. Plugins are allowed in offline play and in direct TCP/IP co-op, where the mod supports it. They are not allowed in project-hosted multiplayer or ladder play.

## Build from source

To build from source, see [CONTRIBUTING.md](CONTRIBUTING.md).

## Documentation

- [CONTRIBUTING.md](CONTRIBUTING.md): developer guide, tests and project layout
- [GLOSSARY.md](GLOSSARY.md): terms used in the launcher
- [docs/third-party.md](docs/third-party.md): third-party components

## License

[MIT](LICENSE). The bundled 7-Zip keeps its own license ([details](docs/third-party.md)).
