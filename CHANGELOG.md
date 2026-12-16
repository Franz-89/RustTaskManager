# Changelog

The section of each version becomes the notes of its release on GitHub.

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
