# Alpha League profile

Status: native interface implemented ([#326](https://github.com/synpoox/resurrected-launcher/issues/326), `src-tauri/src/alpha/`); Play integration is [#328](https://github.com/synpoox/resurrected-launcher/issues/328) and [#329](https://github.com/synpoox/resurrected-launcher/issues/329). Decision: [ADR 0005](../adr/0005-alpha-league-loads-only-release-extensions.md).

Alpha League runs from its own mod folder, `mods/PD2RLeague`, on the same D2R installation as Standard's `mods/PD2Resurrected`. Nothing here adds a second installation, edits the loader's global configuration, or starts a process.

## Interface

- `alpha::check_release(alpha, standard)`: run before staging. The trusted Alpha release manifest must install to `mods/PD2RLeague`, declare the save folder `PD2RLeague` (never Standard's), list `PD2RLeague.mpq/modinfo.json`, and ship every plugin and patch (`d2rloader/plugins/…`, `d2rloader/patches/…`) as `managed`, so none can become a player-edited file.
- Staging is the ordinary install transaction with that manifest. It writes only under `mods/PD2RLeague` and keeps every `WriteGuard` rule; Standard's folder, records and saves are untouched.
- `alpha::preflight(d2r, alpha, standard, loader_version)`: read-only, immediately before an Alpha launch. On success it returns `AlphaProfile { root, save_folder, args }`, with `args` exactly `["-mod", "PD2RLeague"]`; otherwise a `Refusal` naming the reason. Standard play is never affected by a refusal.

## Preflight checks

1. `check_release` again.
2. The loader is in the 1.4 series (`ALPHA_LOADER_SERIES`), where the rules below were verified, and the release allows it.
3. The global `<game>/d2rloader/config/d2rloader.toml` (loader defaults when absent): `[d2rloader.developer] enable_console` is not `true` and `[d2rloader] launch_arguments` has no `-debug_mode` (debug off); `[d2rloader.advanced] allow_mod_extensions` is not `false` (the release's plugins must load) and `trusted_mods` does not name `PD2RLeague` (the loader must keep checking its files). A `trusted_mods` array split over several lines is refused as unreadable.
4. No `*.dll` directly in `<game>/d2rloader/plugins` and no `*.json` directly in `<game>/d2rloader/patches`, unless `allow_global_extensions = false`.
5. `mods/PD2RLeague` is a real folder (not a link or junction). The `*.dll` files directly in its `d2rloader/plugins` and the `*.json` files directly in its `d2rloader/patches` are exactly the release's, each with its published size and SHA-256.
6. `PD2RLeague.mpq/modinfo.json` has the release's bytes and `savepath` `PD2RLeague`, so saves go to `Saved Games\Diablo II Resurrected\mods\PD2RLeague`.
7. Nothing in `PD2RLeague.mpq` is missing from the release inventory; links and junctions there are refused.

## Loader behaviour relied on

From the PluginSDK README (pinned in the toolkit as a submodule) and the default `d2rloader.toml` that D2RLoader 1.4 writes:

- Global plugins (`<game>/d2rloader/plugins`) and patches (`<game>/d2rloader/patches`) load with every mod and never prompt; `allow_global_extensions = false` stops them.
- A mod loads only the `.dll` files directly in its `d2rloader/plugins` and the `.json` files directly in its `d2rloader/patches`; files in subfolders are not loaded. Before loading, D2RCore hashes them against the set the player allowed and loads none if they changed. A mod in `trusted_mods` skips that check; `allow_mod_extensions = false` loads none.
- A mod's own `d2rloader.toml` overrides only `[d2rcore.*]` and the plugin load order, so the switches above come from the global file.
- Debug tools need `enable_console = true` or `-debug_mode`.

## Residual gates

- Preflight is not enforcement. A player can still change files after it runs; hosted standings must not trust it.
- A plugin may load further DLLs at run time (`LoadLibrary`); the loader's check and this preflight cover only the files the loader loads at start.
- Not yet checked in a real game: a disposable D2R copy with loader 1.4 should confirm that `allow_global_extensions = false` keeps a global plugin out and that saves land in the `PD2RLeague` folder.
- A loader series other than 1.4 refuses Alpha until its rules are verified and `ALPHA_LOADER_SERIES` is widened.
