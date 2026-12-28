# OpenDive Desktop

A floating pill, a settings window and a review window around the `opendive` engine, built with
Tauri v2. The engine is linked in as a library, so there is no second process and no local port.

## Run

```sh
cd desktop
npm install
npm run dev
```

Settings opens on the first launch: add your CoveOne API key, choose **Test Connection**, and on macOS
allow Screen Recording and Accessibility. Type a task in the pill and press Return, or choose **Start**
with an empty field to talk. Right-click the pill to quit.

| Argument | Effect |
| --- | --- |
| `--prompt <text>` | Starts a session at launch |
| `--preview <pill\|settings\|review>` | Shows one window for a visual check and allows screenshots of it |
| `--preview-theme <light\|dark>` | Appearance to use instead of the system's |

## Build

`npm run build` makes the bundles for the system it runs on, in `src-tauri/target/release/bundle/`:

- **macOS**: `macos/OpenDive.app` and `dmg/OpenDive_<version>_<arch>.dmg`. Set `CI=true` if the disk image
  step waits for Finder. Builds are ad-hoc signed, so macOS may ask for the permissions again after a
  rebuild.
- **Windows** (needs the MSVC build tools): `nsis/OpenDive_<version>_x64-setup.exe`, next to the plain
  `target/release/opendive-desktop.exe`. The engine has the same runtime requirements as `opendive.exe`;
  see the main README.

## Files

Everything is kept in `desktop/` inside the OpenDive data directory (`OPENDIVE_HOME` overrides it). The
API key is in `config.json`, readable only by you on macOS. The accounts and settings of the `opendive` CLI are
neither read nor changed.
