# Installazione, Impostazioni, tema e spiegazioni: piano di implementazione

> **Per chi esegue:** sotto-skill richiesta: superpowers:subagent-driven-development oppure superpowers:executing-plans, un task alla volta. Ogni passo è una casella `- [ ]`.

- **Obiettivo:** `rtm.exe` si installa da solo in `%ProgramFiles%\RustTaskManager`, ha una pagina Impostazioni a vetro con il tema Sistema/Chiaro/Scuro e spiega i termini tecnici con descrizioni e tooltip.
- **Architettura:**
  - L'installazione riusa il modello dell'helper elevato di IFEO (`rtm.exe --<azione>` avviato con `runas`).
  - Le Impostazioni sono una nuova `View` mostrata come `Tab::Settings`, fuori dalla capsula delle schede.
  - Il tema scelto passa per una preferenza globale letta da `Theme::current()`.
  - I tooltip sono un componente disegnato in software, alimentato da un nuovo metodo `View::help_at`.
- **Stack:** Rust 2024, Win32 tramite i crate `windows`/`windows-sys`, rasterizzazione software (`gfx.rs`, `gfx/glass.rs`), DirectWrite, UI Automation.
- **Spec:** [docs/superpowers/specs/2026-12-17-installazione-impostazioni-tema-design.md](../superpowers/specs/2026-12-17-installazione-impostazioni-tema-design.md). Glossario dei termini: [docs/superpowers/specs/2026-12-17-glossario-termini-tecnici.md](../superpowers/specs/2026-12-17-glossario-termini-tecnici.md).

## Vincoli globali

- `target/release/rtm.exe` resta sotto i 3 MB (oggi circa 2,2 MB).
- Nessun crate GUI nuovo: si disegna con `Graphics` (`gfx.rs`, `gfx/glass.rs`) e i testi usano `TextStyle`.
- "Idle non disegna nulla":
  - il tooltip usa un timer one-shot con id `9` (`TOOLTIP_TIMER`), spento appena scatta;
  - le animazioni passano solo da `Motion` e `MOTION_TIMER` e rispettano `theme.motion`.
- Contrasto del testo ≥ 4.5:1 in entrambi i temi (`Color::contrast`).
- `ifeo::validate_exe_path` non cambia: Program Files resta obbligatorio.
- Percorsi e valori fissi:
  - Cartella: `%ProgramFiles%\RustTaskManager\rtm.exe`.
  - Voce di disinstallazione: `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\RustTaskManager`.
  - Collegamento: `%ProgramData%\Microsoft\Windows\Start Menu\Programs\RustTaskManager.lnk`.
  - Timeout dell'helper: 60 s (`HELPER_TIMEOUT_MS`).
- Testi nuovi in `strings.rs`:
  - si scrive l'italiano;
  - l'inglese lo produce Codex (`gpt-6.1-terra`, `medium`) in un passo dedicato del task, senza toccare chiavi e segnaposto;
  - devono passare `strings_have_matching_placeholders` e `italian_strings_have_no_question_marks_between_letters`.
- Ogni elemento interattivo nuovo ha un nodo UIA con `Name` e, se ha una descrizione, `HelpText`.
- Le modifiche alle impostazioni si salvano con lo stesso percorso di `Command::ToggleAlwaysOnTop` (salvataggio ritardato con `SAVE_TIMER`).
- Controlli prima di ogni commit:
  - `cargo fmt --all --check`;
  - `cargo clippy --workspace --all-targets --quiet -- -D warnings`;
  - `cargo nextest run --workspace`.
- Commit solo sul branch `fase-0`, mai su `main`.

## Punti da sorvegliare in revisione

1. **Zip nuovo avviato mentre una copia installata più vecchia è nell'area di notifica.** Oggi `single_instance` attiverebbe la copia vecchia. Deve invece proporre l'aggiornamento. Test: `peer_decision_*` (Task 9).
2. **UAC annullato durante installazione o disinstallazione.** Non deve cambiare nulla, e l'interruttore torna com'era. Test: `uninstall_touches_hkcu_only_after_elevated_success` e `install_steps_order` (Task 8).
3. **Exe installato cancellato o spostato a mano.** IFEO punta a un file inesistente: lo stato deve essere "rotto" con Ripara, non "di un altro programma". Test: `stale_debugger_is_broken_not_foreign` (Task 10).
4. **Tema scelto a mano con l'alto contrasto di Windows attivo.** Vince l'alto contrasto. I dialoghi VirusTotal ed Esegui seguono il tema scelto. Test: `high_contrast_wins_over_preference` (Task 1).
5. **App chiusa con le Impostazioni aperte.** Al riavvio si apre la scheda precedente. Un `tab=settings` scritto a mano nell'INI ricade su Processi. Test: `settings_tab_is_never_persisted` (Task 4).

---

## Fase 1: Tema

### Task 1: Preferenza del tema

**File:**
- Modifica: `crates/rtm-ui/src/theme.rs`, `crates/rtm-ui/src/settings.rs`, `crates/rtm-ui/src/commands.rs`, `crates/rtm-ui/src/app.rs`
- Test: `mod tests` in `theme.rs` (nuovo) e in `settings.rs`

**Interfacce prodotte:**
- `pub enum ThemePreference { System, Light, Dark }` in `theme.rs` (derive Clone, Copy, Debug, Default=System, PartialEq, Eq), con `fn id(self) -> &'static str` (`"system"|"light"|"dark"`) e `fn from_id(&str) -> Option<Self>`.
- `pub fn set_preference(p: ThemePreference)` e `pub fn preference() -> ThemePreference`, appoggiati a un `static AtomicU8`.
- `pub fn system_prefers_dark() -> bool`, che legge `AppsUseLightTheme`.
- `fn resolve_dark(env: Option<bool>, preference: ThemePreference, system_dark: bool) -> bool`: funzione pura. Precedenza: `RTM_THEME`, poi la preferenza, poi il sistema. L'alto contrasto resta gestito a parte, prima, come oggi.
- `Settings.theme: ThemePreference`, scritto come chiave `theme=` nella sezione `[view]`.
- `Command::SetTheme(ThemePreference)`.

- [x] Scrivere i test:
  - `resolve_dark_follows_system_by_default`;
  - `explicit_preference_overrides_system`;
  - `env_override_beats_preference` (`resolve_dark(Some(false), Dark, true) == false`);
  - `high_contrast_wins_over_preference`: con `high_contrast = true` il `Theme` risultante ha `high_contrast == true` per tutte e tre le preferenze. Serve estrarre una `fn build(dark, accent, high_contrast, …) -> Theme` pura da `current()`;
  - in `settings.rs`, `theme_round_trips` e `unknown_theme_falls_back_to_system`;
  - aggiungere `theme` al letterale di `round_trips_explicit_order_widths_and_placement`.
- [x] Scrivere i test di contrasto in `theme.rs`: `light_and_dark_text_meet_contrast`. Per `Theme::new(dark, Color::rgb(0x0067c0))` con `dark ∈ {false, true}` devono valere `text` su `surface` e su `background` ≥ 4.5, `secondary` su `surface` ≥ 4.5, `accent_text` su `surface` ≥ 4.5.
- [x] Eseguire `cargo nextest run -p rtm-ui theme settings`: i test nuovi falliscono (compilazione).
- [x] Implementare enum, atomico, `resolve_dark`, `build` e il campo `Settings.theme` (`Default` incluso). Se un test di contrasto fallisce, correggere il colore in `Theme::new` e non la soglia.
- [x] Nel caricamento delle impostazioni in `App` chiamare `theme::set_preference(settings.theme)` prima della prima `Theme::current()`.
- [x] Gestire `Command::SetTheme(p)` in `App::execute`: aggiornare `settings.theme`, chiamare `set_preference`, poi `self.on_setting_change()` (che rilegge il tema, applica la barra del titolo, svuota la cache del vetro e ridisegna) e programmare il salvataggio.
- [x] Verificare che `vt_ui.rs` e `run_task.rs` ottengano il tema da `Theme::current()` e non dal registro; correggere se serve.
- [x] Eseguire i test del crate: `cargo nextest run -p rtm-ui`, tutti verdi.
- [x] Commit: `Let the user choose the theme instead of always following Windows`.

## Fase 2: Widget e tooltip

### Task 2: Interruttore, riga di impostazione e navigazione

**File:**
- Modifica: `crates/rtm-ui/src/gfx/glass.rs`
- Test: `mod tests` in `glass.rs`

**Interfacce prodotte** (`impl Graphics`):
- `pub fn toggle(&mut self, rect: Rect, on: bool, progress: f32, hover: bool, enabled: bool)`: pillola alta `rect.height`, pomello circolare. `progress` va da 0 a 1 e fa scorrere il pomello. Acceso usa `accent`; spento usa `border` con il pomello `secondary`; disattivato è a opacità 0.4.
- `pub fn setting_row(&mut self, rect: Rect, title: &str, description: Option<&str>, hover: bool) -> Result<Rect>`: disegna titolo (`TextStyle::Body`, `text`) e descrizione (`TextStyle::Body`, `secondary`, a capo su più righe) e restituisce il rettangolo libero a destra per il controllo.
- `pub fn nav_item(&mut self, rect: Rect, label: &str, selected: bool, hover: bool) -> Result<()>`: la selezione usa `lens(rect, 8.0)`.
- Funzioni pure di metrica in `glass.rs`:
  - `pub fn toggle_size(dpi: Dpi) -> (f32, f32)`, che dà 40×20 DIP scalati;
  - `pub fn knob_x(rect: Rect, progress: f32) -> f32`.

- [x] Scrivere i test:
  - `toggle_size_scales_with_dpi` (a 96 dpi vale (40, 20), a 192 dpi (80, 40));
  - `knob_moves_from_left_to_right` (a `progress` 0 il pomello è dentro il bordo sinistro, a 1 dentro il destro, a 0.5 al centro ± 0.5 px);
  - `toggle_on_paints_accent` su `test_canvas`: il pixel al centro della traccia, lontano dal pomello, ha il colore d'accento.
- [x] Eseguire `cargo nextest run -p rtm-ui glass`: falliscono.
- [x] Implementare i tre metodi e le due funzioni di metrica.
- [x] Rieseguire: verdi.
- [x] Commit: `Add toggle switch, setting row and navigation item widgets`.

### Task 3: Tooltip e testo d'aiuto per le viste

**File:**
- Crea: `crates/rtm-ui/src/tooltip.rs`
- Modifica: `crates/rtm-ui/src/views.rs`, `crates/rtm-ui/src/app.rs`, `crates/rtm-ui/src/window.rs`
- Test: `mod tests` in `tooltip.rs`

**Interfacce prodotte:**
- `pub struct HelpTarget { pub title: Key, pub body: Key, pub anchor: Rect }` (derive Clone, Copy, Debug, PartialEq).
- In `trait View`, un metodo con implementazione di default: `fn help_at(&self, point: Point) -> Option<HelpTarget> { None }`.
- `pub struct Tooltip`, con:
  - `pub fn hover(&mut self, target: Option<HelpTarget>) -> TooltipAction`;
  - `pub fn fire(&mut self) -> bool`, che restituisce true se ora è visibile;
  - `pub fn hide(&mut self) -> bool`;
  - `pub fn visible(&self) -> Option<HelpTarget>`.
- `pub enum TooltipAction { None, StartTimer, Hide }`.
- `pub fn placement(anchor: Rect, size: (f32, f32), bounds: Rect, gap: f32) -> Rect`: sotto l'ancora; sopra se sotto non c'è spazio; spostato in orizzontale per restare dentro `bounds`.
- `pub const TOOLTIP_TIMER: usize = 9` e `pub const TOOLTIP_DELAY_MS: u32 = 500`.
- `pub fn paint_tooltip(gfx: &mut Graphics, context: &PaintContext<'_>, target: HelpTarget, bounds: Rect) -> Result<()>`:
  - vetro `Glass` come gli altri capsule;
  - larghezza massima 320 DIP;
  - titolo in `TextStyle::Header` e corpo in `TextStyle::Body`.

- [x] Scrivere i test:
  - `hover_new_target_starts_timer`;
  - `same_target_does_not_restart`;
  - `leaving_hides`;
  - `fire_shows_pending_only`;
  - `placement_prefers_below`;
  - `placement_flips_above_at_bottom_edge`;
  - `placement_clamps_horizontally`.
- [x] Eseguire `cargo nextest run -p rtm-ui tooltip`: falliscono.
- [x] Implementare `tooltip.rs` e il metodo di default in `View`.
- [x] Collegare il tooltip in `App`:
  - su `MouseEvent::Move` chiamare `view.help_at(p)` (e prima `details_pane.help_at` se il pannello contiene il punto) e passare il risultato a `tooltip.hover`;
  - `StartTimer` diventa `SetTimer(TOOLTIP_TIMER, 500)` e `Hide` un repaint;
  - su `Leave`, rotella, `Down` o tasto chiamare `hide()`.
- [x] In `window.rs`, aggiungere il ramo `WM_TIMER` per `TOOLTIP_TIMER`: `KillTimer`, poi `app.tooltip.fire()` e, se restituisce true, un repaint. In `App::paint` il tooltip si disegna per ultimo.
- [x] Rieseguire i test del crate: verdi.
- [x] Commit: `Add glass tooltips driven by View::help_at`.

## Fase 3: Pagina Impostazioni

### Task 4: Apertura, chiusura e scheda nascosta

**File:**
- Crea: `crates/rtm-ui/src/views/settings.rs` (per ora vuota: layout e paint di sfondo)
- Modifica:
  - `commands.rs`, `views.rs`, `chrome.rs`, `app.rs`, `window.rs`, `menus.rs`, `palette.rs`, `settings.rs`, `strings.rs`;
  - `uia/tree.rs` e `uia/providers.rs`, per il pulsante ingranaggio;
  - `examples/uia_verify.rs`, per la lista dei figli della radice.

**Interfacce prodotte:**
- `Tab::Settings`. **Non** entra in `Tab::ALL` né in `chrome::TABS`. `next()` porta `Settings` a `Processes`.
- `Command::OpenSettings` e `Command::CloseSettings`.
- `App.settings_return: Tab`, cioè la scheda a cui tornare.
- `Chrome.gear: Rect`, un quadrato largo `SEARCH_HEIGHT`, tra la ricerca e "⋯": `search_end = gear.left - 8`.
- `NodeId::SettingsButton` (pattern Invoke, `AutomationId` `"SettingsButton"`).

- [x] Scrivere i test:
  - `settings_tab_is_never_persisted`: un `Settings` con `tab = Tab::Settings` serializza la scheda di ritorno e `parse("[view]\ntab=settings")` dà `Tab::Processes`;
  - `next_from_settings_goes_to_processes`;
  - in `chrome.rs`, `gear_sits_between_search_and_overflow`, con `gear.right <= overflow.left` e `search.right <= gear.left - 8`.
- [x] Eseguire i test: falliscono.
- [x] Implementare:
  - la variante e i rami `match` che il compilatore chiede;
  - la serializzazione della scheda di ritorno;
  - il layout e il disegno dell'ingranaggio, con hover come "⋯";
  - il clic, che dà `OpenSettings`;
  - `OpenSettings`, che salva `settings_return` e mette `tab = Settings`;
  - `CloseSettings`, che torna a `settings_return`.
- [x] Accesso:
  - `Ctrl+,` (`VK_OEM_COMMA`) in `window.rs::keydown`, prima dell'uscita anticipata per la modalità compatta;
  - `Esc` con `tab == Settings` dà `CloseSettings`;
  - voce "Impostazioni…" in cima a `Menu::overflow`;
  - riga `(Command::OpenSettings, Key::Settings)` in testa a `palette::COMMANDS`, con l'etichetta `"Impostazioni…\tCtrl+,"`.
- [x] Aggiungere `NodeId::SettingsButton` ai figli della radice UIA e aggiornare il vettore atteso in `uia_verify.rs` (`["TabList","SearchBox","SettingsButton","OverflowButton",…]`).
- [x] Scrivere le stringhe IT (`Settings`, `Back`) e far produrre l'EN a Codex.
- [x] Eseguire i test del crate: verdi.
- [x] Commit: `Open a settings page from a gear button, Ctrl+, and the menus`.

### Task 5: Contenuto della pagina Impostazioni

**File:**
- Modifica: `crates/rtm-ui/src/views/settings.rs`, `app.rs`, `commands.rs`, `window.rs`, `strings.rs`
- Test: `mod tests` in `views/settings.rs`

**Interfacce consumate:** i widget del Task 2, `ThemePreference` e `Command::SetTheme` (Task 1), i comandi esistenti `ToggleAlwaysOnTop`, `ToggleCompactMode`, `ToggleMinimizeToTray`, `ToggleCpuPercentPerCore`, `ToggleRecordInBackground`, `ToggleCheckUpdates`, `CheckUpdatesNow`, `ToggleStartWithWindows`, `ToggleReplaceTaskManager`, `VirusTotalSettings`, `ShowRules`, `About` e `SetRefreshInterval(Refresh)`.

**Interfacce prodotte:**
- `pub enum Section { General, Appearance, Windows, Monitoring, Privacy, About }`.
- `pub enum SettingId`, con le varianti:
  - `Refresh`, `ConfirmEndTask`, `AlwaysOnTop`, `CompactMode`, `MinimizeToTray`, `CpuPerCore`;
  - `Theme`;
  - `Install`, `ReplaceTaskManager`, `StartWithWindows`;
  - `RecordInBackground`, `ManageRules`;
  - `CheckUpdates`, `VirusTotal`;
  - `AboutApp`.
- `const ROWS: &[(Section, SettingId, Key /*titolo*/, Key /*descrizione*/)]`, nell'ordine e con i testi della spec (§2).
- `pub enum Control { Toggle(bool), Segments(&'static [Key], usize), Button(Key), Status }`.
- `pub enum IntegrationState { Unavailable, Off, On, Broken }`, dove `Unavailable` vuol dire non installato.
- `pub struct SettingsState`:
  - `refresh: Refresh`, `confirm_end_task: bool`, `always_on_top: bool`, `compact_mode: bool`, `minimize_to_tray: bool`, `cpu_per_core: bool`;
  - `theme: ThemePreference`, `system_dark: bool`;
  - `replace_tm: IntegrationState`, `start_with_windows: IntegrationState`;
  - `record_in_background: bool`, `check_updates: bool`, `vt_key_saved: bool`.
- `SettingsView::set_state(&mut self, state: SettingsState)`.
- `SettingsView::focus_step(&mut self, backward: bool) -> Response`.
- `pub fn layout_page(bounds: Rect, dpi: Dpi, scroll: f32) -> PageLayout`, funzione pura:
  - navigazione a sinistra larga 200 DIP;
  - sotto i 640 DIP di larghezza la navigazione diventa una riga in alto;
  - righe alte almeno 56 DIP;
  - card per sezione con raggio 12.
- `Command::ToggleEndTaskConfirmation`, che inverte `skip_end_task_confirmation`.

- [x] Scrivere i test:
  - `every_row_has_title_and_description` (nessuna `Key` vuota in IT né in EN);
  - `nav_collapses_below_640_dip`;
  - `scroll_is_clamped_to_content`;
  - `clicking_section_scrolls_to_its_card`;
  - `toggle_row_emits_its_command` (un clic sull'interruttore di `AlwaysOnTop` dà `Response.command == Some(Command::ToggleAlwaysOnTop)`);
  - `theme_segment_emits_set_theme`;
  - `refresh_segment_emits_interval` (il segmento "2 s" dà `SetRefreshInterval(Refresh::from_millis(2000).unwrap())`; il segmento "In pausa" dà `Command::Pause`);
  - `unavailable_integration_toggle_is_disabled_and_inert`;
  - `focus_cycles_through_controls_in_order`;
  - `space_on_focused_toggle_emits_command`.
- [x] Eseguire `cargo nextest run -p rtm-ui settings`: falliscono.
- [x] Implementare in `views/settings.rs`:
  - `layout`, `paint` (pulsante "← Indietro", titolo, navigazione, card con `setting_row` e i controlli), `mouse` (hover, clic, rotella), `key` (frecce e `Navigation::Toggle`) e `help_at` (`None`);
  - l'animazione dell'interruttore tramite `Motion`, solo se `theme.motion`.
- [x] Collegare in `App`:
  - una `fn settings_state(&self) -> SettingsState`, da chiamare all'apertura e dopo ogni comando eseguito con `tab == Settings`;
  - IFEO e autostart si rileggono dal registro (`ifeo::query_status`, `autostart::ownership`);
  - la chiave VirusTotal si rilegge con l'esistenza di `vt_key_path()`.
- [x] In `window.rs::keydown`, con `tab == Settings`, `VK_TAB` chiama `app.settings_focus_step(shift)`.
- [x] Gestire l'annullamento di un UAC: dopo `ToggleReplaceTaskManager`, a fine worker, rileggere lo stato e ridisegnare, così l'interruttore torna com'era se il registro non è cambiato.
- [x] Scrivere le stringhe IT di titoli e descrizioni (le descrizioni tecniche come nella spec §4) e far produrre l'EN a Codex.
- [x] Eseguire i test del crate: verdi.
- [x] Commit: `Fill the settings page with sections, toggles and segmented choices`.

### Task 6: Accessibilità della pagina Impostazioni

**File:**
- Modifica: `uia/tree.rs`, `uia/providers.rs`, `uia/mod.rs`, `app.rs` (`build_uia_tree`, ramo `Tab::Settings`), `examples/uia_verify.rs`

**Interfacce prodotte:**
- `NodeId::SettingsBack`, `SettingsNav`, `SettingsNavItem(Section)`, `SettingsControl(SettingId)` e `SettingsSegment(SettingId, u8)`.
- Tipi di controllo:
  - navigazione: List / ListItem con SelectionItem;
  - interruttori: Button con **Toggle pattern** (nuovo `IToggleProvider`: `ToggleState` e `Toggle()`, che passa da `UiaAction::Toggle(SettingId)`);
  - segmenti: RadioButton con SelectionItem;
  - pulsanti: Button con Invoke.
- `name` = titolo e `help_text` = descrizione, entrambi da `ROWS`.

- [x] Scrivere un test in `uia/tree.rs`: `settings_nodes_expose_name_and_help_text`, che costruisce un `UiaTree` con `tab = Settings` e verifica `name` e `help_text` di `SettingsControl(AlwaysOnTop)`.
- [x] Eseguire il test: fallisce.
- [x] Implementare i nodi, il Toggle pattern e il ramo `Tab::Settings` in `build_uia_tree`.
- [x] Estendere `uia_verify.rs` con `verify_settings_page`:
  - invocare `SettingsButton`;
  - verificare 6 `SettingsNavItem`;
  - verificare il Toggle pattern e un `HelpText` non vuoto su `AlwaysOnTop`;
  - verificare tre RadioButton per il tema;
  - `Toggle()` su `AlwaysOnTop` cambia `ToggleState`; poi va rimesso com'era.
- [x] Eseguire `cargo build --release`, poi `cargo run -p rtm-ui --example uia_verify --release`: termina senza assert falliti.
- [x] Eseguire i test del crate: verdi.
- [x] Commit: `Expose the settings page to UI Automation`.

## Fase 4: Installazione

### Task 7: Risorsa di versione e icona dell'exe

**File:**
- Crea:
  - `crates/rtm/assets/rtm.ico` (16, 24, 32, 48, 256 px);
  - `crates/rtm/resources.rc`;
  - `crates/rtm/tests/version_resource.rs`.
- Modifica:
  - `crates/rtm/build.rs` e `crates/rtm/Cargo.toml` (build-dep `embed-resource`);
  - `crates/rtm-core/src/details/version.rs` e `crates/rtm-core/src/details.rs`;
  - `xtask/src/main.rs` e `xtask/Cargo.toml` (sottocomando `icon`, dipendenza da `rtm-ui`);
  - `crates/rtm-ui/src/integration/tray.rs` (espone il disegno).

**Interfacce prodotte:**
- `pub fn rtm_core::details::file_version(path: &Path) -> Option<String>`: restituisce `"a.b.c.d"` da `VS_FIXEDFILEINFO`, appoggiandosi a `query_version_info` e `format_fixed_version`.
- `pub fn rtm_ui::integration::tray::render_icon_rgba(size: u32, dark: bool) -> Vec<u32>`: lo stesso disegno dell'icona nella barra delle applicazioni.
- `cargo xtask icon`: scrive `crates/rtm/assets/rtm.ico` da `render_icon_rgba`. Il file generato si committa e la build non lo rigenera.
- La risorsa VERSIONINFO contiene:
  - `FILEVERSION` e `PRODUCTVERSION` da `CARGO_PKG_VERSION` più `.0`;
  - `ProductName "RustTaskManager"`;
  - `CompanyName "Franz-89"`;
  - `FileDescription "RustTaskManager"`.
- Icona con ID `1`.
- `embed_manifest` resta: il manifest non va duplicato nel `.rc`.

- [x] Scrivere il test `crates/rtm/tests/version_resource.rs::binary_carries_package_version`: `file_version(Path::new(env!("CARGO_BIN_EXE_rtm"))) == Some(format!("{}.0", env!("CARGO_PKG_VERSION")))`.
- [x] Eseguire `cargo nextest run -p rtm version_resource`: fallisce (`None`).
- [x] Implementare `file_version`, `render_icon_rgba`, `xtask icon` (scrittura ICO PNG-in-ICO per 256 e BMP per gli altri formati), poi `cargo xtask icon` e il `.rc` con `build.rs`.
- [x] Eseguire il test: verde. In Esplora file → Proprietà → Dettagli di `target\release\rtm.exe` devono comparire la versione e l'icona.
- [x] Controllare la dimensione con `cargo build --release` e `(Get-Item target\release\rtm.exe).Length`: deve essere sotto 3 145 728.
- [x] Commit: `Embed version information and an icon in rtm.exe`.

### Task 8: Logica di installazione (pura) e helper elevato

**File:**
- Crea: `crates/rtm-ui/src/integration/install.rs`
- Modifica: `integration/mod.rs`, `integration/args.rs`, `window.rs` (instradamento dell'helper accanto a `--ifeo`, in `run()`)
- Test: `mod tests` in `install.rs` e in `args.rs`

**Interfacce prodotte:**
- `pub struct InstallChoice { pub replace_tm: bool, pub autostart: bool, pub start_menu: bool }` (Clone, Copy, Debug, PartialEq, Eq, Default). Il default ha `start_menu: true`.
- `pub enum InstallStatus { NotInstalled, Installed { version: Option<String> } }`.
- `pub enum Offer { None, Install, Update }`.
- `pub fn install_dir() -> Option<PathBuf>`, tramite `SHGetKnownFolderPath(FOLDERID_ProgramFiles)` più `RustTaskManager`.
- `pub fn installed_exe() -> Option<PathBuf>`, solo se il file esiste.
- `pub fn status() -> InstallStatus`.
- `pub fn is_running_installed(current: &Path, installed: Option<&Path>) -> bool`, che confronta i percorsi normalizzati con `ifeo::normalize_exe_path`.
- `pub fn integration_exe() -> Option<PathBuf>`: l'exe installato, se c'è; altrimenti l'exe corrente, se passa `ifeo::checked_exe_path()`; altrimenti `None`.
- `pub fn offer(current_version: &str, running_installed: bool, installed_version: Option<&str>, dismissed_for: Option<&str>, via_ifeo: bool, tray: bool) -> Offer`: funzione pura. Il confronto semver riusa `rtm_core::update::is_newer` se accetta stringhe puntate; altrimenti si aggiunge `fn compare_versions(&str, &str) -> Ordering` in `update.rs`. La quarta cifra `.0` si ignora.
- `pub fn uninstall_values(exe: &Path, version: &str, size_kb: u32) -> Vec<(&'static str, RegValue)>`, con `enum RegValue { Sz(String), Dword(u32) }`. I valori sono quelli della spec (DisplayName, DisplayVersion, Publisher `Franz-89`, DisplayIcon `"<exe>",0`, InstallLocation, UninstallString `"<exe>" --uninstall`, EstimatedSize, NoModify=1, NoRepair=1).
- `pub fn install_helper_arguments(choice: InstallChoice) -> String`, che dà `--install-elevated` più `--replace-tm` e/o `--start-menu`. `autostart` non viaggia mai: è HKCU.
- `pub fn install_steps(choice: InstallChoice) -> Vec<Step>` e `pub fn uninstall_steps() -> Vec<Step>`, con `enum Step`:
  - lato elevato: `CopyExe`, `StartMenuShortcut`, `UninstallEntry`, `IfeoOn`, `IfeoOffIfOurs`, `RemoveShortcut`, `RemoveUninstallEntry`, `ScheduleRemoval`;
  - lato HKCU: `AutostartOn`, `AutostartOffIfOurs`.
  - Servono a fissare l'ordine; il lato elevato viene sempre prima di HKCU.
- `pub fn run_install_elevated(choice: InstallChoice, dry_run: bool) -> i32` e `pub fn run_uninstall_elevated(dry_run: bool) -> i32`. Con `dry_run` stampano i passi e i valori e restituiscono 0, come `ifeo::run_cli_mode`.
  - **Copia:** prima `rtm.exe.new` nella cartella di destinazione. Se `rtm.exe` esiste, viene rinominato `rtm.old.exe` (cancellando un eventuale `rtm.old.exe` precedente; se è bloccato si usa `MoveFileExW(DELAY_UNTIL_REBOOT)`). Poi `rtm.exe.new` diventa `rtm.exe`, e `rtm.old.exe` viene programmato per la cancellazione al riavvio.
  - **Collegamento:** `IShellLinkW` più `IPersistFile`.
  - **Rimozione:** un processo `cmd.exe /c` staccato e senza finestra, che ritenta `rmdir /s /q "<dir>"` ogni secondo per un massimo di 10 s. In più `MoveFileExW(DELAY_UNTIL_REBOOT)` su exe e cartella, come ripiego.
- Il registro passa da un helper locale in `install.rs` (RegCreateKeyExW/RegSetValueExW/RegDeleteTreeW su HKLM con `KEY_WOW64_64KEY`), sul modello di `ifeo::write_debugger`.
- `LaunchArgs` nuovi:
  - `install_elevated: bool`, `replace_tm: bool`, `start_menu: bool`;
  - `uninstall_elevated: bool`;
  - `uninstall: bool` (lato utente).
  - Tutti vanno azzerati nel blocco `if parsed.via_ifeo`.

- [x] Scrivere i test:
  - `offer_install_when_missing`;
  - `offer_update_when_installed_is_older`;
  - `no_offer_when_same_or_newer`;
  - `no_offer_when_running_installed_or_via_ifeo_or_tray`;
  - `dismissed_version_suppresses_only_that_version`;
  - `uninstall_values_quote_paths`;
  - `helper_arguments_never_carry_autostart`;
  - `install_steps_order` (passi elevati prima di `AutostartOn`; `IfeoOn` solo se `replace_tm`);
  - `uninstall_touches_hkcu_only_after_elevated_success` (`AutostartOffIfOurs` è l'ultimo);
  - in `args.rs`, `parses_install_helper_flags` e `ifeo_launch_clears_install_flags`.
- [x] Eseguire `cargo nextest run -p rtm-ui install args`: falliscono.
- [x] Implementare `install.rs`, i flag e l'instradamento in `window.rs::run()`. Gli helper `--install-elevated` e `--uninstall-elevated` vengono gestiti prima di `single_instance::acquire`, come `--ifeo`.
- [x] Eseguire i test: verdi.
- [x] Prova a secco: `target\release\rtm.exe --install-elevated --replace-tm --start-menu --dry-run` stampa i passi nell'ordine dei test e non tocca né disco né registro.
- [x] Commit: `Add install and uninstall helpers with a dry-run mode`.

### Task 9: Flusso di installazione dall'interfaccia, aggiornamento e scheda d'invito

**File:**
- Crea: `crates/rtm-ui/src/install_banner.rs`
- Modifica:
  - `integration/install.rs`, `integration/single_instance.rs`;
  - `app.rs`, `window.rs`, `commands.rs`, `settings.rs`, `strings.rs`;
  - `views/settings.rs` (scheda di stato in "Integrazione con Windows"; aggiunge `install: InstallStatus` a `SettingsState`).

**Interfacce consumate:** `install_steps`, `run_*_elevated` e `InstallChoice` (Task 8); i widget del Task 2.

**Interfacce prodotte:**
- `Command::Install(InstallChoice)`, `Command::Uninstall`, `Command::DismissInstallOffer`.
- `Settings.install_prompt_dismissed: Option<String>`, cioè la chiave `install_dismissed=` in `[integration]`.
- `pub fn install::install_from_ui(owner: HWND, language: Language, choice: InstallChoice)`, sul modello di `ifeo::toggle_from_ui`, con un thread di lavoro:
  1. avvia l'helper `runas` e aspetta;
  2. se l'esito è positivo e `choice.autostart`, chiama `autostart::enable(&installed)`;
  3. se è in esecuzione un'istanza dell'exe installato diversa da questo processo, chiama `request_peer_quit()` e aspetta la fine del processo (fino a 5 s);
  4. avvia l'exe installato **non elevato**, con `--tray` se il peer era nascosto nell'area di notifica;
  5. invia a questa finestra un messaggio di uscita vera, non "riduci nell'area di notifica".
  Se l'UAC viene annullato o l'helper fallisce, compare un errore e non cambia nulla.
- `pub fn install::uninstall_from_ui(owner: HWND, language: Language)`, chiamata anche da `--uninstall`:
  1. conferma con TaskDialog;
  2. `request_peer_quit()` se c'è un'altra istanza;
  3. helper `--uninstall-elevated`;
  4. solo se l'esito è positivo, `autostart::disable` se è nostro;
  5. uscita.
- In `single_instance.rs`, il tag nuovo `COPYDATA_QUIT_FOR_UPDATE = 0x5254_4D04` (payload di 0 byte; aggiornare `payload_len`) e `CopyDataEvent::QuitForUpdate`. Il peer risponde a `SendMessageTimeoutW` con `1` se era nascosto nell'area di notifica e `2` se era visibile, poi esce davvero, con lo stesso percorso della voce "Esci" del menu nell'area di notifica.
- `pub fn single_instance::request_peer_quit() -> Option<PeerQuit>`, con `enum PeerQuit { WasInTray, WasVisible }`.
- `pub fn single_instance::peer_exe() -> Option<PathBuf>`, tramite `GetWindowThreadProcessId` e `QueryFullProcessImageNameW`.
- `pub fn install::peer_decision(current_version: &str, peer_exe: Option<&Path>, peer_version: Option<&str>) -> PeerDecision`, con `enum PeerDecision { Forward, AskUpdate }`. Si chiama prima di `acquire`: con `AskUpdate` compare un TaskDialog con i pulsanti "Aggiorna installazione" e "Apri la versione installata". Il primo esegue `install_from_ui` con le scelte attuali (IFEO e autostart come sono oggi); il secondo inoltra come oggi.
- `pub struct InstallBanner` in `install_banner.rs`, con `layout(bounds, dpi) -> f32` (altezza occupata), `paint`, `mouse -> Response` e `set_offer(Offer)`. È una card a vetro in cima all'area della vista, con titolo "Installa RustTaskManager" o "Aggiorna installazione", tre righe con `toggle` (i default di `InstallChoice`) e i pulsanti Installa e Non ora. La vista si accorcia della sua altezza.

- [x] Scrivere i test:
  - `peer_decision_forwards_same_version`;
  - `peer_decision_asks_when_peer_is_older_installed_copy`;
  - `peer_decision_forwards_when_peer_is_not_installed_copy`;
  - `quit_for_update_payload_round_trips` (codifica e decodifica del tag nuovo);
  - `banner_reserves_height_only_with_offer`;
  - `banner_buttons_emit_install_and_dismiss` (Installa dà `Command::Install(choice)` con le levette modificate; Non ora dà `DismissInstallOffer`);
  - `dismiss_saves_current_version`.
- [x] Eseguire i test: falliscono.
- [x] Implementare il protocollo di uscita, `peer_decision` prima di `acquire` in `window.rs::run()`, `install_from_ui`, `uninstall_from_ui`, il banner e il calcolo di `offer(...)` all'avvio in `App`.
- [x] Nella sezione "Integrazione con Windows" delle Impostazioni, la riga `SettingId::Install` mostra lo stato ("Installato in …", "Non installato") e il pulsante adatto: Installa (con `InstallChoice::default()`), Aggiorna, Disinstalla.
- [x] Gestire `--uninstall` (UninstallString) in `window.rs::run()`: chiamare `uninstall_from_ui` con una finestra proprietaria nulla e uscire senza aprire la finestra principale.
- [x] Scrivere le stringhe IT e far produrre l'EN a Codex.
- [x] Eseguire i test del crate: verdi.
- [x] Commit: `Install, update and uninstall from the app with an invitation card`.

### Task 10: Le opzioni di integrazione puntano all'exe installato; Ripara

**File:**
- Modifica: `integration/ifeo.rs`, `integration/autostart.rs`, `views/settings.rs`, `app.rs`, `commands.rs`, `strings.rs`

**Interfacce prodotte:**
- `ifeo::toggle_from_ui` e `run_cli_mode(Enable)` scrivono `install::integration_exe()`, non `current_exe()`. Se il valore è `None`, l'errore è "Installa RustTaskManager per usare questa opzione".
- `pub fn ifeo::status_for(value: Option<&DebuggerValue>, ours: &[&Path], exists: impl Fn(&Path) -> bool) -> IfeoStatus`, con la variante nuova `IfeoStatus::Broken(String)`: il valore punta a un file `rtm.exe` che non esiste. È "nostro" se corrisponde all'exe installato o a quello corrente.
- `autostart::ownership_of` è "nostro" se il programma corrisponde a uno qualsiasi dei percorsi in `ours: &[&Path]`. La firma diventa `ownership_of(stored: &Stored, ours: &[&Path]) -> Ownership` e i chiamanti vanno aggiornati.
- `Command::RepairIntegration`, che esegue l'helper `--ifeo on --force`, il quale scrive l'exe installato.
- `IntegrationState::Broken` nelle Impostazioni mostra l'avviso e il pulsante Ripara.

- [x] Scrivere i test:
  - `stale_debugger_is_broken_not_foreign`;
  - `debugger_matching_installed_exe_is_ours_even_from_portable_copy`;
  - `autostart_owned_by_installed_path_is_ours`;
  - `enable_without_integration_exe_is_refused`.
- [x] Eseguire i test: falliscono.
- [x] Implementare. Le voci attuali del menu "⋯" e della palette continuano a funzionare con i percorsi nuovi.
- [x] Prova a secco: `target\release\rtm.exe --ifeo on --dry-run`, eseguito da `target\release`, riporta il percorso in Program Files se è installato, altrimenti il rifiuto.
- [x] Eseguire i test del crate: verdi.
- [x] Commit: `Point integration options at the installed copy and add Repair`.

## Fase 5: Spiegazioni nelle schede

### Task 11: Testi del glossario

**File:**
- Modifica: `crates/rtm-ui/src/strings.rs`, e il glossario se si tolgono righe

- [x] **Rivedere il glossario con l'utente** (108 voci, in `docs/superpowers/specs/2026-12-17-glossario-termini-tecnici.md`): togliere le voci troppo ovvie, correggere le spiegazioni incerte (`StartupImpact`, `DiagLive`, `DiagGap`, `SvcStartBoot`/`System`) e controllare che ognuna resti entro 160 caratteri.
- [x] Aggiungere una chiave `Help<Termine>` per ogni voce rimasta, con l'italiano del glossario.
- [x] Far produrre a Codex l'inglese di tutte le chiavi `Help*` in un solo passaggio. Il tono è semplice, per un utente non esperto. Restano invariati i nomi propri (Windows, VirusTotal, ETW, IFEO) e i segnaposto.
- [x] Eseguire `cargo nextest run -p rtm-ui strings`: verde.
- [x] Commit: `Add plain-language help texts for technical terms`.

### Task 12: Tooltip sulle intestazioni di colonna

**File:**
- Modifica:
  - `view_model.rs` (`Column`), `table.rs`, `grid.rs`;
  - `views/processes.rs`, `views/startup.rs`, `views/services.rs`;
  - `uia/tree.rs` (`help_text` per `HeaderItem`).

**Interfacce prodotte:**
- `Column::help(self) -> Option<Key>`, `StartupColumn::help(self) -> Option<Key>` e l'equivalente per le colonne dei servizi.
- `Table::header_column_at(&self, p: Point) -> Option<(Column, Rect)>` e `Grid::header_column_at(&self, p: Point) -> Option<(usize, Rect)>`.
- `help_at`, implementato in `ProcessView`, `StartupView` e `ServicesView`: restituisce `HelpTarget { title: column.label(), body: help, anchor: header_cell_rect }`.

- [x] Scrivere i test:
  - `header_column_at_maps_points_to_columns` (in `table.rs` e `grid.rs`; i punti fuori dall'intestazione danno `None`);
  - `obvious_columns_have_no_help` (`Name` → `None`);
  - `pid_column_has_help`.
- [x] Eseguire i test: falliscono.
- [x] Implementare, poi aggiungere `help_text` ai nodi UIA delle intestazioni che esistono già (`HeaderItem(Column)`). Non si creano nodi nuovi solo per questo.
- [x] Eseguire i test del crate: verdi.
- [x] Prova dal vivo: un hover di mezzo secondo su "PID" mostra il tooltip, che sparisce quando il mouse esce. Con l'app ferma, Gestione attività non deve mostrare ridisegni continui.
- [x] Commit: `Explain technical columns with tooltips`.

### Task 13: Icona ⓘ sulle etichette tecniche

**File:**
- Modifica:
  - `gfx/glass.rs` (`info_badge`);
  - `views/performance.rs`, `views/diagnosis.rs`, `details_pane.rs`;
  - `uia/tree.rs` (`help_text` per i nodi esistenti `PerfFigure`, `Diag*` e i campi del pannello dei dettagli).

**Interfacce prodotte:**
- `impl Graphics { pub fn info_badge(&mut self, rect: Rect, hover: bool) }`: cerchio da 14 DIP, bordo `secondary`, "i" in `TextStyle::Body`, accento in hover.
- `pub fn info_badge_rect(label: Rect, label_width: f32, dpi: Dpi) -> Rect`: funzione pura, 4 DIP dopo il testo e centrata in verticale.
- Ogni vista registra durante `layout` (o `paint`, se lì si conoscono le larghezze del testo; in quel caso con una `Cell<Vec<…>>`) le coppie `(Rect, HelpTarget)` delle etichette che hanno una `Help*`. `help_at` le cerca.

- [x] Scrivere i test:
  - `info_badge_follows_label_text`;
  - `performance_help_at_finds_commit_label` (dopo `layout` con un rettangolo fisso, il punto al centro del badge di "Commit" restituisce `HelpCommit`).
- [x] Eseguire i test: falliscono.
- [x] Implementare per Prestazioni, Diagnosi e Dettagli processo, seguendo il glossario.
- [x] Eseguire i test del crate: verdi.
- [x] Commit: `Add info badges with explanations to technical labels`.

## Fase 6: Verifica e documentazione

### Task 14: Controllo visivo dei due temi

- [x] Con `cargo build --release` avviare l'app con tema Chiaro e poi Scuro (dalla pagina Impostazioni) e catturare uno screenshot di ogni scheda, delle Impostazioni, del banner d'installazione, di un tooltip e dei dialoghi VirusTotal ed Esegui.
- [x] Correggere i colori fissi in `gfx/glass.rs`, `chrome.rs`, `gfx.rs` e `window.rs` che nel tema scuro risultano illeggibili o fuori tono, spostandoli nel `Theme`. Rieseguire i test di contrasto del Task 1.
- [x] Commit, se ci sono modifiche: `Fix hard-coded colors that clashed with the dark theme`.

### Task 15: Prova dal vivo di installazione e IFEO

Serve l'utente per confermare l'UAC.

- [x] Eseguire `target\release\rtm.exe`, che si trova fuori da Program Files. Compare il banner. Installare con "Sostituisci Task Manager" acceso. Risultati attesi:
  - l'app si riapre da `C:\Program Files\RustTaskManager\rtm.exe`;
  - c'è il collegamento nel menu Start;
  - c'è la voce in "App installate";
  - Ctrl+Shift+Esc apre RustTaskManager.
- [x] Con l'app installata aperta nell'area di notifica, alzare la versione solo localmente (senza commit), ricompilare e avviare il nuovo exe. Deve comparire "Aggiorna installazione" e la nuova versione deve riaprirsi nell'area di notifica. Ripristinare poi la versione.
- [x] Rinominare a mano l'exe installato: le Impostazioni mostrano "rotto" (senza copia installata offrono Ripristina). Con IFEO verso un `rtm.exe` inesistente e la copia installata presente, Ripara rimette a posto Ctrl+Shift+Esc.
- [x] Disinstallare da "App installate". Risultati attesi:
  - la cartella sparisce entro circa 10 s;
  - spariscono collegamento, voce e IFEO;
  - Ctrl+Shift+Esc riapre il Task Manager di Windows;
  - `settings.ini` è ancora lì.
- [x] Annullare l'UAC durante la disinstallazione (quello di Windows da App installate e quello dell'app dalle Impostazioni): non cambia nulla e la copia aperta resta aperta. L'annullamento durante l'installazione usa lo stesso percorso di codice ed è coperto dai test, non provato dal vivo.
- [x] Segnare come provata anche la riga IFEO del piano generale (`docs/plans/rust-task-manager-plan.md`, riga 142).

### Task 16: Prestazioni, dimensione e documentazione

**File:**
- Modifica: `README.md` (sezione "Installazione"), `CHANGELOG.md`, `docs/ui-design.md`, `docs/bench.md` se cambiano i numeri

- [x] Eseguire `cargo xtask` (benchmark): la mediana del frame resta ≤ 4 ms e l'app inattiva non disegna nulla.
- [x] Verificare che `target\release\rtm.exe` resti sotto i 3 MB.
- [x] Aggiornare la documentazione:
  - README: installazione dall'exe, disinstallazione, uso portatile ancora possibile;
  - CHANGELOG, sezione "Unreleased";
  - `docs/ui-design.md`: interruttore, tooltip, ⓘ, pagina Impostazioni, selettore del tema.
- [x] Eseguire i controlli completi: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --quiet -- -D warnings`, `cargo nextest run --workspace`.
- [x] Commit: `Document installation, settings page and theme choice`.
