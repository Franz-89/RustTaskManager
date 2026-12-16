# UI design

Reference for every UI task. The goal is the plan's: as fast as the built-in Task Manager, calmer and clearer to read, fully usable from the keyboard.

## Principles

- **Speed first.** Draw only on a new snapshot, input or resize. No animations, no transitions, no shadows, no blur. A frame must cost under 2 ms.
- **One system.** Every size comes from the metrics below, every color from the theme table. No ad-hoc values.
- **Native where it pays.** Text input (search box), menus (context menu, overflow menu), confirmations (TaskDialog) and file dialogs are native Win32 controls: they bring IME, accessibility and familiar behaviour for free. Everything else (tabs, table, graphs, status bar) is drawn by our own software renderer (`gfx.rs`: a GDI DIB, our fills/lines/icons, DirectWrite text). No Direct2D/Direct3D: the GPU driver alone cost 30-40 MB of private memory, and the app must keep working when the GPU driver hangs.
- **Numbers line up.** Numeric columns are right-aligned with tabular figures.
- **Follow Windows.** Light/dark theme, accent color, per-monitor DPI and the user's UI language.

## Metrics (DIPs, scaled by the monitor DPI)

| Element | Value |
|---|---|
| Default window | 1100 × 720, minimum 640 × 400; position and size are remembered |
| Top bar | 44 high, 12 horizontal padding |
| Tab | text + 16 horizontal padding, 2 high accent underline on the active tab |
| Search box | 280 wide (shrinks to 160), 28 high, vertically centred in the top bar |
| Mode switch (App · Albero · Elenco) | segmented control, 26 high, under the top bar, left aligned, 8 vertical margin |
| Table header | 28 high |
| Table row | 24 high |
| Icon | 16 × 16, 8 left padding, 6 gap to the text |
| Tree indent | 16 per level, chevron 10 |
| Cell padding | 8 horizontal |
| Scrollbar | 8 wide drawn overlay, 12 on hover |
| Status bar | 24 high |
| Graph (performance view) | sparkline 48 high in the side list, main graph fills the area |

## Typography

- Font: `Segoe UI Variable Text` when installed (Windows 11), else `Segoe UI`.
- Body and rows 12 DIP regular; headers 12 DIP semibold; tab labels 13 DIP; big numbers in the performance view 24 DIP semibold.
- Numbers: OpenType feature `tnum` (tabular figures).
- Text that does not fit ends with an ellipsis (DirectWrite trimming), never wraps.

## Colors

The theme follows `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme` and updates on `WM_SETTINGCHANGE` ("ImmersiveColorSet"). The accent comes from `HKCU\Software\Microsoft\Windows\DWM\AccentColor` (ABGR), default `#0067C0`. The title bar uses `DWMWA_USE_IMMERSIVE_DARK_MODE` in dark mode.

| Token | Light | Dark |
|---|---|---|
| background | `#FFFFFF` | `#1C1C1E` |
| surface (top bar, header, status bar) | `#F7F7F8` | `#232326` |
| border (1 px hairlines between bars and table) | `#E4E5E8` | `#34353A` |
| text | `#1B1C1F` | `#E8E8EA` |
| text secondary (headers, status, units) | `#5C5F66` | `#9A9CA3` |
| hover row | `#F0F2F5` | `#2A2B2F` |
| selected row | accent at 16% over background, plus a 2 px accent bar on the left | accent at 28% |
| heat (cell tint) | `#F5A623` with alpha 0 → 0.32 | `#F5A623` with alpha 0 → 0.28 |
| warning text (not responding, unsigned) | `#C42B1C` | `#FF99A4` |
| graph CPU / memory / disk / network / GPU | accent / `#8E5CD9` / `#2E9E6A` / `#C27C0E` / `#D9468C` | same, 15% lighter |

No gridlines in the table: rows are separated by space only.

## Layout of the main window

```
┌──────────────────────────────────────────────────────────────────────┐
│ Processi  Prestazioni                    [ Cerca (Ctrl+F)…   ]  [⋯] │ top bar
├──────────────────────────────────────────────────────────────────────┤
│ [App | Albero | Elenco]                                              │ mode switch (process view only)
│ Nome                 Stato        CPU 12%  Memoria 61%  I/O  GPU 4% │ header with totals
│ ▸ ◼ Chrome (14)                    3,1%     1.204 MB   0,2 MB/s 1%  │ rows
│   ◼ explorer.exe                   0,4%       98 MB     0 MB/s       │
│ …                                                                    │
├──────────────────────────────────────────────────────────────────────┤
│ 445 processi · CPU 12% · Memoria 9,8/16 GB · Disco 3% · GPU 4%   1 s │ status bar
└──────────────────────────────────────────────────────────────────────┘
```

- Tabs: **Processi**, **Prestazioni**. Later phases add **Avvio**, **Servizi** and **Diagnosi**.
- The overflow button `⋯` opens a native menu: Esegui nuova attività…, Riavvia Esplora risorse, Riavvia come amministratore, Sempre in primo piano ✓, Modalità compatta, Velocità di aggiornamento ▸ (0,5 s / 1 s / 2 s / 5 s / In pausa), Sostituisci Task Manager di Windows ✓, Informazioni.
- Status bar right side: refresh interval, or "In pausa".

## Process view

### Modes

- **App** (default): one row per app root (`ProcessStats::app_root`), named after the window title's app (file description, else image name) with the member count; values are the sums of its members; expandable to the members. Roots without a window are listed under a "Processi in background" section header; Windows system processes (session 0 and under `C:\Windows`) under "Processi di Windows".
- **Albero**: parent/child tree from `parent_pid` (a parent counts only if it started before the child). Orphans are roots.
- **Elenco**: every process, flat.

Expansion state is kept per `ProcessKey` across refreshes and modes.

### Columns

Default: Nome · Stato · CPU · Memoria · I/O · GPU (GPU only if the machine has a GPU adapter).
Optional (header context menu, native, with checkmarks): PID · Processo padre · Sessione · Descrizione · Editore · Versione · Firma · Percorso · Riga di comando · Thread · Handle · Working set · Picco working set · Letture I/O · Scritture I/O · Tempo CPU · Titolo finestra.

- Name cell: icon, name; hung windows show the status "Non risponde" in warning color; suspended processes (all threads suspended — later phase) "Sospeso".
- Header cells of CPU, Memoria, I/O, GPU show the machine total (e.g. "CPU 12%").
- Heat tint on CPU (0 → 0, ≥ 50% of the machine → max), Memoria (0 → 0, ≥ 25% of physical memory → max), I/O (0 → 0, ≥ 50 MB/s → max), GPU (0 → 0, ≥ 50% → max), linear in between.
- Formats (locale aware: `GetNumberFormatEx` separators): CPU `3,1%` (one decimal, `0%` when exactly zero); memory in MB with thousand separators (`1.204 MB`), GB above 10 GB; rates `0,2 MB/s`, `0 MB/s` below 0.05.
- Columns are resizable (drag the header edge), reorderable (drag the header), sortable (click; second click reverses; sorting applies to siblings in App/Albero). Sort, order, widths and visibility are saved.

### Interaction

- Mouse: hover highlight, click selects, Ctrl/Shift extend the selection, double-click on a group toggles it, right-click opens the context menu for the selection.
- Keyboard: ↑ ↓ PgUp PgDn Home End move; ← collapses or goes to the parent; → expands; Space toggles; Delete ends the selected tasks (with confirmation); Shift+Delete ends the process tree; Ctrl+F or `/` focuses search; Esc clears search then returns focus to the table; any printable character typed in the table starts a search; Ctrl+K opens the command palette; Ctrl+Tab switches tab; F5 samples now; Ctrl+Shift+Esc in the app does nothing special.
- Selection is kept by `ProcessKey` across refreshes. Exited processes leave the selection.
- The visible rows are passed to `Sampler::prioritize_details` after each scroll or refresh.

### Search

Filters case-insensitively on name, PID (exact or prefix), description, image path, command line and window title. In App and Albero modes, a matching child keeps its ancestors visible. The status bar shows "N di M processi" while a filter is active.

## Performance view

- Left: list of resources (CPU, Memoria, each disk, each network interface, each GPU), each with a 48 DIP sparkline and the current value.
- Right: the selected resource's big graph (history of the last 60 s at the current interval; later phases extend this) and a grid of figures (CPU: utilization, frequency, processes, threads, handles, uptime, per-core toggle; Memoria: in use, available, committed/limit, cached, paged/non-paged pool, compressed, plus a composition bar; Disco: read/write rate, active time; Rete: sent/received, link speed; GPU: engines, dedicated/shared memory, temperature).

## Strings and language

All user-visible text lives in `crates/rtm-ui/src/strings.rs`: a key enum and one table per language (English and Italian), chosen from `GetUserDefaultUILanguage` (Italian for any `it-*`, English otherwise). English is written by the developer; Italian is produced by the translation step. The Italian names shown in this document are the target wording.

## Diagnosis view (phase 3)

A third tab, **Diagnosi**, answers "why is my PC slow?" and "who is holding this?".

```
┌──────────────────────────────────────────────────────────────────────┐
│ Processi  Prestazioni  Diagnosi              [ Cerca…           ] ⋯ │
├──────────────────────────────────────────────────────────────────────┤
│ Timeline (last 60 min)  CPU ▁▂▇█▃▁  Memoria ▂▂▃▃▃  Disco ▁▁▅▁  GPU ▁ │  stacked mini graphs, shared time axis
│                 ▲ cursor 14:32:05                                    │  click/drag to move the cursor
├───────────────────────────────┬──────────────────────────────────────┤
│ Problemi rilevati (3)         │ At 14:32:05                          │
│ ● chrome.exe usa il 100% di   │  CPU: chrome.exe 31%, svchost 4%…    │  top processes at the cursor
│   un core da 4 minuti         │  Memoria: …   I/O: …   GPU: …        │
│   [Mostra] [Termina]          │                                      │
│ ● Memoria impegnata al 92%    │                                      │
│ ○ (resolved) Disco saturo …   │                                      │
├───────────────────────────────┴──────────────────────────────────────┤
│ Chi usa…  [ trascina qui un file o una cartella ]   [ porta: ____ ]  │
└──────────────────────────────────────────────────────────────────────┘
```

- **Timeline**: one row per resource (CPU, Memoria, Disco, Rete, GPU), 36 DIP each, sharing the time axis of the history buffer (up to 60 min). A vertical cursor (accent) selects an instant; ← → move it by one sample, Home/End jump to the oldest/latest. When the cursor is on the latest sample it follows live data.
- **Findings** (left): active findings first (filled dot, warning color for severity "high"), then resolved ones from the last hour (hollow dot, secondary text). Each has a one-line plain-language title, one line of explanation, the time it started, and up to two buttons (drawn, keyboard reachable): *Mostra* selects the process in the Processes tab; *Termina* runs EndTask through the normal confirmation. Clicking a finding moves the timeline cursor to its start.
- **At the cursor** (right): top processes per metric at the selected instant, from the per-sample top-N history.
- **Who uses…** (bottom bar, 44 DIP): a drop target for files and folders (also a *Sfoglia…* button) and a port field. Results appear in the right pane as a list (process, PID, what it holds); *Mostra* / *Termina* as above. Folders: processes with files open under that folder are found through the handle search of phase 5; until then folders report "non supportato".
