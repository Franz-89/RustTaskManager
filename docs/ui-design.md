# UI design

Reference for every UI task. The goal is the plan's: as fast as the built-in Task Manager, calmer and clearer to read, fully usable from the keyboard.

## Principles

- **Speed first.** Draw only on a new snapshot, input, resize or a running animation. The only animations are the short ones listed under "Motion", driven by a timer that exists only while one runs; an idle window paints nothing. Glass blur is software-rendered on quarter-resolution samples of the pixels under floating shapes only, and cached while those pixels do not change. A frame must stay under 4 ms median (6 ms at 1650 × 1080); see "Visual system: glass".
- **One system.** Every size comes from the metrics below, every color from the theme table. No ad-hoc values.
- **Native where it pays.** Text input (search box), menus (context menu, overflow menu), confirmations (TaskDialog) and file dialogs are native Win32 controls: they bring IME, accessibility and familiar behaviour for free. Everything else (tabs, table, graphs, status bar) is drawn by our own software renderer (`gfx.rs`: a GDI DIB, our fills/lines/icons, DirectWrite text). No Direct2D/Direct3D: the GPU driver alone cost 30-40 MB of private memory, and the app must keep working when the GPU driver hangs.
- **Numbers line up.** Numeric columns are right-aligned with tabular figures.
- **Follow Windows.** Light/dark theme, accent color, per-monitor DPI and the user's UI language.

## Metrics (DIPs, scaled by the monitor DPI)

| Element | Value |
|---|---|
| Default window | 1100 × 720, minimum 640 × 400; position and size are remembered |
| Top bar | 48 high, 12 horizontal padding; floats over the content (glass) |
| Tab | text + 16 horizontal padding; the tabs form one capsule (3 padding around them) and the selected tab is a lens pill inside it |
| Search box | capsule, 280 wide (shrinks to 160), 34 high, vertically centred in the top bar; the native edit starts 25 from its left edge and ends 12 from its right |
| Mode switch (App · Albero · Elenco) | segmented capsule, 26 high plus 3 track padding on each side, under the top bar, left aligned, 8 vertical margin |
| Table header | 28 high, glass strip inset 4 from the table edges |
| Table row | 24 high; selection and hover pill inset 4 horizontally and 1 vertically, radius 6 |
| Icon | 16 × 16, 8 left padding, 6 gap to the text |
| Tree indent | 16 per level, chevron 10 |
| Cell padding | 8 horizontal |
| Scrollbar | 8 wide drawn overlay, 12 on hover |
| Status bar | 36 high band holding a floating capsule: 12 side margins, 4 above, 6 below, 14 text inset |
| Details pane strip | 40 high, card inset 5 from the pane edges |
| Focus ring | 2 stroke, 2 gap |
| Graph (performance view) | sparkline 48 high in the side list, main graph fills the area |

## Typography

- Font: `Segoe UI Variable Text` when installed (Windows 11), else `Segoe UI`.
- Body and rows 12 DIP regular; headers 12 DIP semibold; tab labels 13 DIP semibold; section titles (timeline, findings, performance cards) 15 DIP semibold; big numbers in the performance view 24 DIP semibold.
- Numbers: OpenType feature `tnum` (tabular figures).
- Text that does not fit ends with an ellipsis (DirectWrite trimming), never wraps.

## Colors

The theme is chosen in Settings: System (default), Light or Dark (`theme` in `settings.ini`). Precedence: Windows high contrast, then `RTM_THEME`, then the setting, then Windows. With System, the theme follows `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme` and updates on `WM_SETTINGCHANGE` ("ImmersiveColorSet"). The accent comes from `HKCU\Software\Microsoft\Windows\DWM\AccentColor` (ABGR), default `#0067C0`. The title bar uses `DWMWA_USE_IMMERSIVE_DARK_MODE` in dark mode.

| Token | Light | Dark |
|---|---|---|
| background (ambient base) | `#F4F6FA` | `#1B1C1F` |
| surface (cards, solid fields, glass tint) | `#FFFFFF` | `#26282D` |
| border (1 px hairlines of cards, buttons and fields) | `#DCE1E9` | `#3C3F46` |
| text | `#191C23` | `#F3F4F6` |
| text secondary (headers, status, units) | `#4C5360` | `#B9BEC9` |
| hover | `#E9ECF1` | `#34363B` |
| selected (token: accent over background) | accent at 22% | accent at 30% |
| selection pill | accent at 22% plus a 1 px accent hairline at 55% | accent at 30%, same hairline |
| hover pill | black at 6% | white at 6% |
| accent text (sort arrows) | accent mixed towards text until 4.5:1 against surface | same |
| heat (cell pill) | `#F5A623` with alpha 0 → 0.27 | `#F5A623` with alpha 0 → 0.25 |
| warning text (not responding, unsigned) | `#C42B1C` | `#FF99A4` |
| graph CPU / memory / disk / network / GPU | accent / `#8E5CD9` / `#2E9E6A` / `#C27C0E` / `#D9468C` | same, 15% lighter |
| graph area fill | line color at 30% → 0 | same |

No gridlines in the table: rows are separated by space only, and rows scroll under the glass header and the status capsule.

## Visual system: glass

The look is inspired by Apple's Liquid Glass, translated to a dense Windows tool: a calm ambient backdrop, a few floating glass shapes that blur the content scrolling under them, and solid rounded cards for everything that does not scroll. Everything is drawn in software by `gfx.rs` and `gfx/glass.rs`; no system backdrop API (Mica, Acrylic, `SetWindowCompositionAttribute`) is used.

- **Ambient backdrop.** The window background is a procedural diagonal wash of the accent over `background`: light = accent 5% → 0, dark = accent 10% · (1 − t)⁵ (a glow in one corner). It is a one-row ramp restored per scanline, never re-rendered per frame.
- **Floating chrome.** The content area spans the whole window. The tab capsule, search field, overflow button and status capsule float above it, and the table header is a glass strip. Rows, icons and graphs continue underneath, but the chrome zones (top bar, toolbar row, status row) are veiled with the ambient: content shows only through the glass shapes, never beside them, and the rounded-corner cutouts of each shape are cleared to the ambient too.
- **Cards.** Performance, Diagnosis, Startup and Services content sits on cards (`surface`, 1 px `border`, radius 12). Glass is used only where content scrolls beneath it; at most one glass layer covers any pixel, except under the palette sheet.
- **Alignment.** Cards, the tab capsule and the status capsule share a 12 DIP left and right edge, with 8 DIP gaps between cards.

### Materials

| Style | Used for | Tint alpha light / dark (over `surface`) | Blur | Rim | Shadow: spread / offset, peak alpha light / dark |
|---|---|---|---|---|---|
| Floating | tab capsule, overflow button, status capsule | 0.56 / 0.50 | yes | yes | 8 / 2.5 DIP, 0.14 / 0.30 |
| Header | table header strip | 0.62 / 0.56 | yes | yes | none |
| Sheet | command palette | 0.82 / 0.78 | yes | yes | 24 / 8 DIP, 0.18 / 0.40 |
| Field | search field | solid `surface` | no | yes | 8 / 2.5 DIP, 0.14 / 0.30 |

- **Auto-contrast.** The alpha above is a starting value, raised in 0.05 steps until text meets the contrast rule below.
- **Capture and blur.** The pixels already rendered under the shape (plus a margin, clipped to the visible area) are averaged down 4× into a small buffer, blurred with 3 box passes (horizontal and vertical each) at that quarter resolution, saturated ×2 around luma, tinted, and expanded back with 4× interpolation. The box radius is rq = 1.75 DIP in quarter-resolution texels (at least 1), a sigma of about 9 DIP. The result is cached per shape and recomputed only when the sampled pixels changed.
- **Sheen.** A white wash of alpha 10/255 (light) or 6/255 (dark) at the top of the shape, fading to 0 at the bottom.
- **Rim.** Two rings of 1 physical pixel. Outer ring: light `#0C1A33` at alpha 0.10 (top-left) → 0.20 (bottom-right); dark white at 0.22 → 0.05. Inner specular ring: light white at 0.95 at the top-left, fading to 20% along x and to 0 at the bottom; dark white at 0.14, fading the same way.
- **Shadow.** A cached quarter mask per (radius, spread, peak) with smoothstep falloff, painted only outside the opaque core of the shape. The Header strip casts none.
- **Corners.** Every shape is rounded with coverage-based anti-aliasing. The shape is always the full rectangle: a clip or band edge never rounds a corner.

### Radii

| Element | Radius (DIP) |
|---|---|
| Palette sheet | 16 |
| Card | 12 |
| Control (button, input) and glass header strip | 8 |
| Selection and hover pill | 6 (heat pill inside a cell: 5) |
| Capsules (tab capsule, search, overflow, status, segmented tracks and segments) | height / 2 |
| Lens inside a capsule | height / 2 − 3 (concentric with the 3 DIP track padding) |
| Focus ring | radius of the element + 4 |

An element inside a rounded shape uses the outer radius minus the padding between them.

### Controls

- **Card:** `surface` fill, 1 px `border`.
- **Button:** radius 8; fill `surface` (light) or `surface` mixed 6% with `text` (dark); hover fills with `hover`; 1 px `border`, no accent border on hover.
- **Segmented control** (tabs, mode switch, details sub-tabs, CPU toggle): a capsule track (black 5% light, white 6% dark; the tab capsule adds black 4% in light so the lens reads as raised) with a lens for the active segment. Lens: light = white at 0.96, a small shadow (spread 4, offset 1 DIP, 0.12) and an outer hairline `#0C1A33` at 0.08; dark = white at 0.13 plus an inner top highlight (white 0.18). A hovered inactive segment gets a neutral pill at 6%.
- **Selection pill:** see Colors. It is inset 4 horizontally and 1 vertically, radius 6.
- **Focus ring:** 2 DIP accent stroke, 2 DIP outside the element. It is drawn only after a key press and is cleared by the next mouse click. The search field draws its own ring while its native edit has focus.
- **Search field.** It uses the solid `Field` material, not blurred glass, because it hosts the native EDIT control (IME, accessibility). The control paints an opaque background that must equal `surface` in both themes (`WM_CTLCOLOREDIT`). While the command palette is open the edit is hidden (it would show through the dim layer) and the field is drawn as plain text by the chrome instead.
- **Command palette:** a Sheet centred vertically over a dim layer (`#080E1A` at 0.28 light, 0.46 dark; a cheap fill, not a blur). The input is a radius 8 field on `background` with a focus ring; results use the selection pill.
- **Details pane:** a 40 DIP strip card, inset 5 from the pane edges, holds the sub-tab segmented control and the close button. The pane first restores the ambient under its bounds so rows never show through.
- **Diagnosis timeline:** rows are adaptive, 22–36 DIP.

- **Toggle switch:** a pill about 40 x 20 DIP with a knob, accent fill when on. It slides in about 120 ms (no animation with reduced motion). It is exposed to UI Automation with the Toggle pattern.
- **Setting row:** title, a one-line secondary description that is always visible, and the control aligned to the right.
- **Navigation item:** a left-hand list entry with the same lens highlight as the tabs.
- **Tooltip:** a glass sheet, at most about 320 DIP wide, with the term in bold followed by one or two plain sentences. It appears after about 500 ms of hover, uses a single timer (so an idle app repaints nothing) and disappears when the mouse leaves, on scroll or on a key press. Column headers carry it without an icon; technical labels in the tabs and the details pane carry a small info badge (ⓘ) with the same tooltip. Keyboard focus never lands on the badge; the text is the `HelpText` of the header or label for screen readers.
- **Invitation card:** a glass card at the top of the current page ("Install RustTaskManager" or "Update installation") with three checkboxes and the buttons Install and Not now.

### Settings page

`Tab::Settings` is not in the tab capsule, is skipped by Ctrl+Tab and is not restored at startup. It opens from the gear button, Ctrl+, , the `...` menu or the command palette; `Esc` or the back button returns to the previous tab. A navigation column on the left lists the sections (General, with the theme; Windows integration; Monitoring; Privacy and network; About, with the link to the release notes); the content scrolls in cards on the right, and in a narrow window the navigation becomes a row of capsules above it. Every change applies and is saved at once. If a setting needs UAC and it is cancelled, the control returns to its previous state. Registry-backed switches (Task Manager replacement, start with Windows) are read from the registry each time the page opens, and are disabled with a hint to install first when the app is not installed. The install status card shows the install location and offers Install, Update, Repair or Uninstall as appropriate. The page and its controls are in the UI Automation tree (toggles with the Toggle pattern, segments as radio buttons, navigation as a list).

### Dark popup menus

Native popup menus (context, overflow, header) are switched to the dark appearance when the theme is dark, through the uxtheme menu-mode API available from Windows 10 version 1903; on older builds they stay light.

### Motion

| Animation | Duration | Curve | Notes |
|---|---|---|---|
| Tab lens slide | 180 ms | ease-out cubic | Starts from where the lens currently is, so interrupting a slide is smooth. |
| Command palette open | 120 ms | ease-out cubic | Opacity 0 → 1 plus a 4 DIP rise. |
| Details pane open | 160 ms | ease-out cubic | The pane height grows from 0. |

- A 15 ms repaint timer exists only while an animation is active. When the last one ends the timer is killed, and nothing repaints until the next snapshot, input or resize.
- Reduced motion: when Windows animations are off (`SPI_GETCLIENTAREAANIMATION` = FALSE), or in high contrast, no animation starts and no timer is created; state changes apply in one frame. A minimized or tray-hidden window finishes a running animation at once.
- A theme or system settings change (`WM_SETTINGCHANGE`, `WM_SYSCOLORCHANGE`, `WM_THEMECHANGED`, DWM color change) that alters the theme ends every running animation at its final state.

### Contrast rule

Text on glass keeps at least 4.5:1. For every glass shape the tint alpha starts at the table value and is raised in 0.05 steps until both `text` and `text secondary` reach 4.5:1 against the worst blurred texel under it (the darkest in light, the lightest in dark). Accent-colored text (sort arrows) uses `accent text`: the accent mixed towards `text` until it reaches 4.5:1 against `surface`. A unit test checks the rule against backdrops from black to white in both themes.

### Fallbacks

- **Transparency effects off** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\EnableTransparency` = 0): Floating, Header and Sheet render like Field: solid `surface` with rim and shadow, no capture, no blur.
- **High contrast** (`SPI_GETHIGHCONTRAST`): the theme maps to the system colors (`COLOR_WINDOW`, `COLOR_WINDOWTEXT`, `COLOR_HIGHLIGHT`). No glass, no ambient wash, no gradients or graph area fills, no shadows, no rim (a 1 px border instead), no heat tint, no animation. Selection is a 1 px accent outline; the lens is a `selected` fill with a 1 px `text` outline. This path is verified by code review only; no test switch exercises it.
- **Reduced motion:** see Motion.

### Test switches

Read once at startup; they never touch the Windows settings.

| Variable | Effect |
|---|---|
| `RTM_THEME=light\|dark` | Forces the light or dark theme. |
| `RTM_TRANSPARENCY=0` | Behaves as if transparency effects were off (solid surfaces). |
| `RTM_INSTANCE_SCOPE=<name>` | Suffixes the window class and single-instance mutex, so a test instance never forwards to or blocks a running copy. |

### Banded rendering

On the Processes tab, with the details pane and the palette closed, the frame is painted into a DIB one band tall (144 DIP; the last band always holds the whole status capsule and its shadow) and each band is copied to the window in turn, instead of one window-sized DIB. Glass layers are keyed per band. This costs no frame time and saves about 5 MiB of private memory at 1650 × 1080. Every other view paints a single full-height surface.

### Known limits

- The drop-zone hint in the Diagnosis "Who uses" bar is the native cue banner of its edit control and cannot ellipsize; a very narrow window clips it.

## Layout of the main window

```
┌──────────────────────────────────────────────────────────────────────┐
│ ( Processi  Prestazioni )              ( ⌕ Cerca (Ctrl+F)…   )  (⋯) │ top bar (glass)
├──────────────────────────────────────────────────────────────────────┤
│ [App | Albero | Elenco]                                              │ mode switch (process view only)
│ Nome                 Stato        CPU 12%  Memoria 61%  I/O  GPU 4% │ header with totals
│ ▸ ◼ Chrome (14)                    3,1%     1.204 MB   0,2 MB/s 1%  │ rows
│   ◼ explorer.exe                   0,4%       98 MB     0 MB/s       │
│ …                                                                    │
├──────────────────────────────────────────────────────────────────────┤
│  ( 445 processi · CPU 12% · Memoria 9,8/16 GB · Disco 3%    1 s )   │ status capsule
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

- **Timeline**: one row per resource (CPU, Memoria, Disco, Rete, GPU), adaptive 22–36 DIP each (they shrink to fit short windows so nothing overlaps at the minimum size), sharing the time axis of the history buffer (up to 60 min). A vertical cursor (accent) selects an instant; ← → move it by one sample, Home/End jump to the oldest/latest. When the cursor is on the latest sample it follows live data.
- **Findings** (left): active findings first (filled dot, warning color for severity "high"), then resolved ones from the last hour (hollow dot, secondary text). Each has a one-line plain-language title, one line of explanation, the time it started, and up to two buttons (drawn, keyboard reachable): *Mostra* selects the process in the Processes tab; *Termina* runs EndTask through the normal confirmation. Clicking a finding moves the timeline cursor to its start.
- **At the cursor** (right): top processes per metric at the selected instant, from the per-sample top-N history.
- **Who uses…** (bottom bar, 44 DIP): a drop target for files and folders (also a *Sfoglia…* button) and a port field. Results appear in the right pane as a list (process, PID, what it holds); *Mostra* / *Termina* as above. Folders: processes with files open under that folder are found through the handle search of phase 5; until then folders report "non supportato".
