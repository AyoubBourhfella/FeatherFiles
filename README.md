<div align="center">
  <img src="crates/rf-app/assets/featherfiles.svg" width="96" height="96" alt="FeatherFiles logo" />
  <h1>FeatherFiles</h1>
  <p><strong>Lightweight, fast Windows file manager &amp; dock — tuned for minimal RAM, CPU, and GPU usage.</strong></p>
  <p>
    <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/license-MIT-38BDF8?labelColor=0D1117" /></a>
    <a href="https://github.com/AyoubBourhfella/FeatherFiles/releases"><img alt="Releases" src="https://img.shields.io/github/v/release/AyoubBourhfella/FeatherFiles?color=0284C7&labelColor=0D1117" /></a>
  </p>
</div>

---

> **Attribution:** **FeatherFiles** is a modified fork of [**rustyfiles**](https://github.com/gelenmedya/rustyfiles), originally created and maintained by **Özer Güzel (`gelenmedya`)** under the MIT License. All original architecture, file engine, Dock, DirectLook, and core features belong to the upstream project; this fork focuses on minimal resource consumption, gaming friendliness, privacy hardening, and cleanup tooling.

---

## What Changed in FeatherFiles

Compared to upstream `rustyfiles`, FeatherFiles includes:

- **Three Resource Modes (`Normal` / `Low resource` / `Ultra`)** in **Settings → Advanced → Performance**:
  - **Low resource mode:** Forces opaque solid surfaces across both the main window and Dock (detaching HyperGlass capture/blur), disables UI animations and smooth scroll, caps thumbnail/icon caches (8 MB / 512 entries), skips DirectLook pre-warming at startup, and trims idle working set every 60 seconds.
  - **Ultra (max optimization):** Cuts caches further (1–2 MB / 128 entries), disables Dock icon magnification and live hover previews, slows background polling intervals, and clears idle caches + trims working set every 20 seconds.
- **Automatic Game Mode (Fullscreen Detection):**
  - Enabled by default (`game_mode_auto = true`, toggleable in **Settings → Advanced → Performance**). Whenever a fullscreen game or application is active, FeatherFiles automatically switches into Ultra mode, pauses Dock glass/tone polling, releases cached thumbnails/icons, and trims working-set memory until you exit or Alt+Tab back.
- **WizTree-Style Disk Cleanup Actions:**
  - Disk Usage view supports direct **Delete (Recycle Bin)** (`Delete`) and **Permanent Delete** (`Shift+Delete`) with confirmation, header action bar, context menu entries, `F5` rescan, live freed-space counter (`-X MB`), and instant tree size updates + memory trimming when navigating away.
- **`Win+E` File Explorer Takeover Fix:**
  - Writes and heals both `shell\open\command` and `shell\opennewwindow\command` verbs under `HKCU` CLSID, recognizes Windows 11 Explorer Home / Quick Access / This PC namespace views, and hands them cleanly to FeatherFiles.
- **Privacy & Security Hardening:**
  - Removed background add-on/theme manifest polling (fetches only when user opens Add-ons), removed Speed Test result sharing, hardened TLS/proxy behavior and elevated helper command validation, and verified zip extraction paths.
- **FeatherFiles Identity & Theme:**
  - Custom geometric vector logo & wordmark, signature **Feather** palette (`themes/feather/theme.toml`), and self-hosted update feed pointed at [`AyoubBourhfella/FeatherFiles`](https://github.com/AyoubBourhfella/FeatherFiles).

---

## Key Upstream Capabilities (from `gelenmedya/rustyfiles`)

- Native Rust + GPUI desktop file manager (tabs, dual panes, instant drive name index, bulk rename, undo/redo)
- Built-in archive browsing & editing (`zip`, `7z`, `rar`, `tar`, `zst`)
- **DirectLook** Quick Look previews (`Space`) and file format conversion
- Built-in Git status indicators, commit/pull/push/branch UI
- Optional floating **Dock** and Open/Save file dialog integration

---

## Building & Creating the Installer

Requires the stable Rust toolchain, MSVC build tools, and `.NET SDK` (for `vpk` CLI).

```powershell
# Run library tests
cargo test -p rf-app --lib
cargo test -p rf-win --lib

# Build release binaries and pack Velopack installer (Setup.exe + Portable zip)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1
```

Outputs are written to `target\installer\Releases\`:
- `featherfiles-win-Setup.exe` — Per-user Velopack installer (preserves `%APPDATA%\rustyfiles` settings and configures updates from your GitHub Releases)
- `featherfiles-win-Portable.zip` — Portable archive

See [`PRIVACY.md`](PRIVACY.md) for the exact list of optional network requests and [`LICENSE`](LICENSE) for MIT licensing details.
