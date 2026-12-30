<div align="center">
  <img src="crates/rf-app/assets/featherfiles.svg" width="96" height="96" alt="FeatherFiles logo" />
  <h1>FeatherFiles</h1>
  <p><strong>Lightweight, ultra-fast Windows file manager, floating dock &amp; productivity suite — engineered for minimal RAM, CPU, and GPU usage.</strong></p>
  <p>
    <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/license-MIT-38BDF8?labelColor=0D1117" /></a>
    <a href="https://github.com/AyoubBourhfella/FeatherFiles/releases"><img alt="Releases" src="https://img.shields.io/github/v/release/AyoubBourhfella/FeatherFiles?color=0284C7&labelColor=0D1117" /></a>
  </p>
</div>

---

> **Attribution:** **FeatherFiles** is a modified fork of [**rustyfiles**](https://github.com/gelenmedya/rustyfiles), originally created and maintained by **Özer Güzel (`gelenmedya`)** under the MIT License. All upstream architecture, file engine, Dock, DirectLook, and core capabilities belong to the upstream project; this fork extends it with ultra-low resource modes, automatic Game Mode, live Dock hardware telemetry, built-in themes, Disk Cleanup tooling, Folder Diff/Sync, Screenshot Studio upgrades, and privacy hardening.

> [!WARNING]
> **Windows Explorer / Shell Replacement Disclaimer:** FeatherFiles includes advanced options to intercept or hide parts of Windows Explorer / the Windows taskbar. **I take zero responsibility** for broken desktops, missing taskbars, or system issues if you choose to turn off or replace Windows Explorer (`explorer.exe`). **Only enable Explorer or shell-replacement features if you are comfortable with Windows internals and know how to re-enable Explorer** (for example: opening Task Manager with `Ctrl+Shift+Esc` → *Run new task* → `explorer.exe`, or restoring `HKCU`/`HKLM` Shell values). Use those toggles strictly at your own risk.

---

## Key Capabilities & Features

### File Manager & Power Navigation
- **Native Rust + GPUI Speed:** Hardware-accelerated interface with tabs, pinned tabs, optional vertical tab sidebar, dual-pane split view, breadcrumbs, tags, undo/redo, and bulk file renaming.
- **Session & Workspace Profiles:** Save multi-tab/split layouts as named session profiles and restore or switch workflows in one click from the Command Palette (`Ctrl+P`).
- **Fast Multi-Selection (`Shift` & `Ctrl`):** Responsive range selection (`Shift+Click`), toggle selection (`Ctrl+Click`), additive ranges (`Ctrl+Shift+Click`), and rapid-click protection across Folder views and Disk Usage views.
- **Instant File & In-File Content Search:** Real-time NTFS/drive name indexing plus fast text/content search inside files across folders and source trees.
- **Recursive Folder Compare & Sync:** Side-by-side directory diff showing Left Only, Right Only, Newer, Size Diff, Kind Mismatch, and Identical files with one-way **Sync Left → Right** / **Sync Right → Left** actions.
- **Archives, Checksums & Git Integration:** Browse and edit `zip`, `7z`, `rar`, `tar`, and `zst` archives inline; verify and compare **CRC32, MD5, SHA-1, and SHA-256** hashes with file-to-file comparison; inspect Git status, commit, branch, pull, and push right inside folders.
- **DirectLook (`Space`) & Format Converter:** Instant previews for images, video/audio playback, PDFs, code, fonts, e-mails (`.eml`), SVG, PSD/JXL, plus built-in media/document format conversion and Open/Save dialog integration (`rf-dialog`).

### Minimal Resource Usage & Automatic Game Mode
- **Three Resource Modes (`Normal` / `Low resource` / `Ultra`)** in **Settings → Advanced → Performance**:
  - **Low resource mode:** Forces opaque solid surfaces (detaching glass capture/blur), disables UI animations and smooth scroll, caps thumbnail/icon caches (8 MB / 512 entries), skips DirectLook pre-warming at startup, and trims idle working set every 60 seconds.
  - **Ultra (max optimization):** Shrinks caches further (1–2 MB / 128 entries), disables Dock magnification and hover previews, slows background timers, and purges idle caches + trims memory every 20 seconds.
- **Automatic Game Mode (Enabled by Default):** Automatically detects any fullscreen game or application, shifts into **Ultra** mode, pauses Dock glass/tone/telemetry polling, clears cached thumbnails/icons, and trims working-set memory until you exit or `Alt+Tab` back.

### Floating Dock & Live System Telemetry
- **Full Floating Dock Replacement (Optional):** Start menu panel with search and pinned/recommended apps, Control Centre, Clock & Calendar panel, Notification Center, Hover Window Previews, `Alt+Tab` App Switcher, multi-monitor support, and Quick Search (`Win+S`).
- **Opt-In Hardware & Network Monitor (`CPU` / `RAM` / `GPU` & Speed):**
  - Enable **Show resource usage** and/or **Show internet speed** under **Settings → Dock → Right island** (both off by default).
  - Displays live **CPU %**, **RAM %**, auto-detected **GPU %** (via Windows PDH `\GPU Engine(*)\Utilization Percentage`), and live **Download / Upload throughput** (`↓` / `↑`).
  - Clicking the readout opens Windows Task Manager; **all telemetry sampling pauses cleanly and the readout hides whenever a fullscreen app or Game Mode is active** so zero background CPU/Win32 work runs while gaming.
- **Top Launcher Bar (`Beta`):**
  - Lightweight Nexus-style top-edge bar (**Settings → Dock & shell → Launcher Bar (Beta)**, off by default) for apps, `.lnk` shortcuts, Steam/game `.url` files, and folders with drag-and-drop reordering, optional reflections, magnification, auto-hide/smart-hide, and right-click management.
  - Co-hosts inside the Dock process when the Dock is running (zero extra process overhead), and strips startup/caches/animations/swapchain margins in **Ultra Low / Performance** modes.

### Built-In Screenshot & Snipping Studio
- **Reliable Capture Everywhere:** Works cleanly even when Task Manager or elevated UAC/admin windows are open.
- **Live Annotation & Redaction:** Draw arrows, rectangles, highlights, freehand pen strokes, numbered callout badges, and blur/pixelate redactions with undo support before saving or copying.
- **Always-On-Top Floating Pins, Delayed Capture & OCR:** Pin captured screenshots onto your screen (scrollable zoom & opacity), schedule delayed captures (3s/5s), extract text via Windows OCR, and export to PNG, JPEG, or WebP.

### Disk Usage, Duplicate Finder & Cleanup
- **WizTree-Style Analyzer:** High-speed NTFS/folder treemap + ranked list with **Shift+Click**, **Ctrl+Click**, `Ctrl+A` selection, live freed-space tracking, and direct **Recycle Bin** (`Delete`) or **Permanent Delete** (`Shift+Delete`).
- **Duplicate Finder & One-Click Cleanup Presets:** Locate exact duplicate files by content hash, and inspect/clean Windows Temp folders, thumbnail/shader caches, and Recycle Bin from dedicated cleanup presets.

### Themes, Privacy & Shell Fixes
- **10 Curated Built-In Themes + Custom Theme Folders:** Switch presets instantly with visual color swatches in **Settings → Appearance → App theme** (`Catppuccin Mocha`, `Catppuccin Latte`, `Nord`, `Dracula`, `Tokyo Night`, `One Dark`, `Rosé Pine`, `Gruvbox Dark`, `Everforest`, `Midnight OLED`), or drop your own `theme.toml` + custom icon pack into `%APPDATA%\rustyfiles\themes\`.
- **Privacy & Shell Reliability:** No unsolicited background add-on/theme manifest polling, no external speed-test sharing, hardened elevated helper validation, fixed `Win+E` Explorer takeover verbs, fixed `Win` / `Win+S` / `Alt+Tab` behavior over elevated windows, direct packaged-app file activation (e.g. Windows Photos) with DirectLook fallback when Explorer is replaced as the shell, and built-in **Velopack** auto-updates from GitHub Releases.

---

## Building & Creating the Installer

Requires the stable Rust toolchain, MSVC build tools, and `.NET SDK` (for `vpk` CLI).

```powershell
# Run workspace library tests
cargo test -p rf-core -p rf-win -p rf-elevate -p rf-app --lib

# Build release binaries and pack Velopack installer (Setup.exe + Portable zip)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1
```

Outputs are written to `target\installer\Releases\`:
- `featherfiles-win-Setup.exe` — Per-user Velopack installer (preserves `%APPDATA%\rustyfiles` settings and auto-updates from [`AyoubBourhfella/FeatherFiles`](https://github.com/AyoubBourhfella/FeatherFiles/releases))
- `featherfiles-win-Portable.zip` — Portable archive

See [`PRIVACY.md`](PRIVACY.md) for the exact list of optional network requests and [`LICENSE`](LICENSE) for MIT licensing details.
