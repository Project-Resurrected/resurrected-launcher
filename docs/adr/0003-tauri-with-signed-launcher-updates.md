# Use Tauri with signed launcher updates

Build the fresh launcher with Tauri 2, React/TypeScript and a Rust native core to support the artwork-led UI while keeping installation and process operations native. The owner permits Tauri's key-based launcher-update signatures, which avoid a bespoke updater and do not require a paid Windows publisher certificate; signed game-release metadata and paid Authenticode certificates remain deferred. This narrows the earlier signature deferral for launcher self-updates only and requires protected signing keys and a recovery plan.

The updater passes the running executable's folder to the NSIS installer as `/D`, so an update lands in the folder the launcher is actually running from rather than the path recorded by an earlier install. The first build with this behavior must be installed manually by anyone who moved the launcher before it.

See the [architecture resolution](https://github.com/synpoox/resurrected-launcher/issues/8) for the module interfaces, implementation order and validation gates.
