# Changelog

The section of each version becomes the notes of its release on GitHub.

## [0.4.0] - 2026-12-18

### Added
- One-click update for installed copies: when a newer release is available, a notification-area balloon announces it once per version. Clicking the balloon, the status bar notice, or `Install version <version>` in Settings downloads the standalone executable from GitHub, verifies its SHA-256 fingerprint, replaces `rtm.exe` after a UAC prompt, and restarts the app. Updates are downloaded only when you click to update; portable copies continue to open the release page in the browser.
- `What's new` row in Settings › Privacy and network to open the release page with the list of changes.

## [0.3.0] - 2026-12-18

### Added
- The interface is now also in Spanish, French, German, Brazilian Portuguese, Russian, Simplified Chinese, Japanese and Korean, besides English and Italian. It follows the Windows display language; other languages, Traditional Chinese included, show English.

### Changed
- `Check now` answers on its own row in Settings: checking, up to date, or the error. When a newer release exists the row says so and the button becomes `Download…`, which opens the release page. `Check now` in the ⋯ menu opens Settings at that row.
- Errors when saving or removing the VirusTotal key appear on the VirusTotal row in Settings, or in a dialog when Settings is not open. Checking a file on VirusTotal without a key opens the key dialog.
- Export errors appear in a dialog instead of the status bar.
- In Settings, status texts are right-aligned with the buttons and toggles.
- Removed the `Accent color` and `Version` rows from Settings: the first offered nothing to choose, and the update check already shows the version.

### Fixed
- Scrolling Settings to the end now selects `About` in the navigation.

## [0.2.2] - 2026-12-18

### Added
- The `VirusTotal…` dialog explains how to get a free API key, and `Get a free key…` opens the VirusTotal sign-up page.

## [0.2.1] - 2026-12-17

### Changed
- The install card now has all three options switched on: replace Task Manager, start with Windows and Start menu shortcut. Switch off the ones you don't want before pressing Install.
- The daily update check is on by default for new settings. It only asks GitHub for the latest release and never downloads anything; turn it off in Settings › Privacy and network. Existing settings keep your current choice.

## [0.2.0] - 2026-12-17

### Install and uninstall
- The same `rtm.exe` can install itself to `%ProgramFiles%\RustTaskManager\rtm.exe` with one UAC prompt. On the first run outside Program Files an invitation card offers it, with options to replace Task Manager, start with Windows and add a Start menu shortcut. `Not now` hides the card for that version; running the portable exe from any folder still works.
- The install registers an entry in Windows "Installed apps", so the app can be uninstalled from there. Uninstalling keeps your settings in `%APPDATA%`.
- A newer `rtm.exe` offers `Update installation`. If the installed copy is running (for example in the tray), it is asked to close cleanly and the updated copy starts in its place, in the tray if the old one was there.
- `Repair` resets the Task Manager replacement when it points to an `rtm.exe` that no longer exists. When a copy is installed, the integration options always use the installed path.
- If another program already replaces Task Manager, the install asks whether to replace it, install without replacing, or cancel.
- A renamed copy (for example `rtm (1).exe` saved twice by the browser) can still update the installed one.

### Settings page
- New Settings page (gear button, `Ctrl+,`, `...` menu or command palette) with General, Appearance, Windows integration, Monitoring, Privacy and network, and About sections. Changes apply immediately.
- Theme choice: System (default), Light or Dark, applied without restart. Windows high contrast still takes precedence.
- Popup menus follow the dark theme (Windows 10 version 1903 and later).

### Plain-language help
- Tooltips on technical column headers and info badges next to technical labels explain terms such as working set, private bytes, handles, commit, ETW and IFEO. The same text is exposed to screen readers.

### Accessibility
- The Settings page and the install card work with the keyboard (Tab, Space, Enter, Esc) and with screen readers, which are told when a switch or choice changes.

## [0.1.0] - 2026-12-16

First public release.

### Processes
- App, tree and list views with CPU, memory, disk, network and GPU columns; search with `session:<n>` and `user:<name>` filters.
- End task or tree, priority and affinity, open file location, rules that apply priority or affinity to new processes.
- Details pane with general information, network connections, loaded modules and a security check (unusual paths, SHA-256, optional VirusTotal lookup with your own API key).
- Optional CPU % per core (100% = one logical core).

### Performance
- CPU, memory, paging file, disk, network and GPU graphs, with a per-core CPU view.

### Diagnosis: what is slowing down my PC
- Detectors for CPU pinned at the top, growing memory, commit near the limit, paging file nearly full, heavy paging, saturated disk or GPU, growing handle counts and hung windows, explained in plain words.
- One-hour history with the top processes for each moment; click the timeline to see who was responsible.
- Find who uses a file (drag it onto the window or browse) or a port, and search open handles.

### Startup and services
- Startup programs, scheduled tasks and third-party services in one list, with enable and disable.
- Services list with start, stop, restart and startup type.

### Everywhere
- Glass look inspired by Liquid Glass, light and dark themes, with fallbacks when transparency is off, in high contrast and with reduced motion.
- A single window: opening it again brings the existing one to the front.
- Command palette (Ctrl+K), optional tray icon, compact mode, optional replacement for Ctrl+Shift+Esc.
- Command line: `rtm list`, `rtm kill`, `rtm who-uses`, `rtm port`, `rtm export`.
- English and Italian.
- Optional once-a-day update check against this releases page; no telemetry.

### Measurements
On a Windows 10 desktop PC, compared with the built-in Task Manager: window visible in 27 ms (42 ms), 8.9 MiB private memory (40.7 MiB), 0.15% average CPU (0.25%).
