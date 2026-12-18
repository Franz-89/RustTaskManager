# Aggiornamento con un clic: piano di implementazione

> **Per chi esegue:** sotto-skill richiesta: superpowers:subagent-driven-development oppure superpowers:executing-plans, un task alla volta. Ogni passo è una casella `- [ ]`.

- **Obiettivo:** la copia installata di `rtm.exe` installa una versione nuova con un clic sull'avviso e una conferma UAC: scarica l'exe da GitHub, ne verifica l'impronta, lo sostituisce e si riavvia.
- **Architettura:**
  - `rtm-core/src/update.rs` impara a leggere gli asset della release (nome, indirizzo, `digest`) e a scaricare e verificare l'exe in memoria.
  - Un nuovo helper elevato `rtm.exe --update-elevated <versione>` (modulo `rtm-ui/src/integration/self_update.rs`) scarica, verifica e scambia l'exe in Program Files; il processo normale lo avvia con il `runas` già esistente, poi rilancia il nuovo exe non elevato e si chiude.
  - Gli avvisi sono tre: fumetto dell'area di notifica (nuovo, `NIF_INFO`), barra di stato e riga delle Impostazioni.
- **Stack:** Rust 2024, Win32 tramite `windows`/`windows-sys`, WinHTTP (`net::http_get`), parser JSON interno (`security::json::Json`), SHA-256 via BCrypt (`security/hash.rs`).
- **Spec:** [docs/superpowers/specs/2026-12-18-aggiornamento-con-un-clic-design.md](../superpowers/specs/2026-12-18-aggiornamento-con-un-clic-design.md)

## Vincoli globali

- Nessun crate nuovo. HTTP solo con `net::http_get`, JSON solo con `security::json::Json`.
- Nome dell'asset, contratto condiviso tra `xtask` e `update.rs`: `RustTaskManager-<versione>-<arch>.exe`, con `<arch>` uguale a `x64` o `arm64`, `<versione>` senza `v`.
- Indirizzi di download accettati: solo quelli che iniziano con `https://github.com/Franz-89/RustTaskManager/releases/download/`.
- Impronta: campo `digest` dell'asset nel formato `sha256:` seguito da 64 cifre esadecimali. Asset senza `digest` valido: niente aggiornamento.
- Dimensione massima dell'exe scaricato: 16 MiB (`MAX_EXE_BYTES`).
- Nulla viene scaricato senza un clic dell'utente: il download lo fa solo l'helper elevato.
- Il fumetto compare una volta per versione; la versione già annunciata sta in `settings.ini`, `[updates] notified=<versione>`.
- Le copie portatili non si aggiornano da sole: i loro avvisi aprono la pagina della release, come oggi.
- `target/release/rtm.exe` resta sotto i 3 MB.
- Ogni nuova `Key` va in `strings.rs` (inglese e italiano) e negli 8 file `strings/*.rs`, nello stesso ordine. Le traduzioni le fa Codex (task 7).
- Prima di ogni commit: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --quiet -- -D warnings`, `cargo nextest run --workspace`.
- Modifica rispetto allo spec: il processo non elevato non può cancellare file in Program Files, quindi il vecchio exe lo elimina l'helper (nella revisione finale il nome è diventato `rtm.old.exe`, quello già usato dall'installazione, al posto di `rtm.exe.old`) (al riavvio di Windows con `schedule_delete_at_reboot`, e all'inizio dell'aggiornamento successivo).

## Punti da controllare in revisione

- UAC annullato: nessun file toccato, nessun messaggio d'errore, l'avviso resta e si può riprovare.
- Nel frattempo è uscita un'altra versione (la `latest` non coincide con quella cliccata): l'helper rifiuta con un errore chiaro invece di installare una versione diversa da quella annunciata. Test nel task 3.
- `rtm.exe.old` di un aggiornamento precedente ancora presente e non cancellabile: lo scambio riesce lo stesso. Test nel task 3.
- Scrittura del nuovo exe fallita a metà: il vecchio `rtm.exe` torna al suo posto. Test nel task 3.
- Download più lento di 60 s: il processo normale aspetta l'helper fino a 180 s invece del timeout standard. Controllo nel task 4.

---

## Task 1: Asset della release e verifica dell'exe in `rtm-core`

**File:**
- Modifica: `crates/rtm-core/src/update.rs`
- Modifica: `crates/rtm-core/src/security/hash.rs`, `crates/rtm-core/src/security/mod.rs`

**Interfacce prodotte:**
- `pub struct Asset { pub name: String, pub url: String, pub size: u64, pub sha256: Option<[u8; 32]> }`
- `Release` acquista il campo `pub assets: Vec<Asset>` (letti da `assets[].name`, `browser_download_url`, `size`, `digest`).
- `pub const DOWNLOAD_PREFIX: &str = "https://github.com/Franz-89/RustTaskManager/releases/download/"`
- `pub const MAX_EXE_BYTES: usize = 16 * 1024 * 1024`
- `pub fn current_arch() -> &'static str`: `"arm64"` se `target_arch = "aarch64"`, altrimenti `"x64"`.
- `pub fn exe_asset_name(version: &str, arch: &str) -> String`
- `pub fn exe_asset<'a>(release: &'a Release, arch: &str) -> Result<&'a Asset, UpdateError>`: asset col nome giusto, indirizzo con `DOWNLOAD_PREFIX`, `sha256` presente, `size <= MAX_EXE_BYTES`.
- `pub fn fetch_latest(current: &str) -> Result<Release, UpdateError>`: la stessa richiesta di `check`, senza confronto di versione; `check` la riusa.
- `pub fn download_exe(asset: &Asset, current: &str) -> Result<Vec<u8>, UpdateError>`: divide l'indirizzo in host e percorso, `http_get` con limite `MAX_EXE_BYTES`, stato 200, poi `verify_exe`.
- `pub fn verify_exe(bytes: &[u8], expected: &[u8; 32]) -> Result<(), UpdateError>`: impronta uguale e i primi due byte sono `MZ`.
- Nuove varianti di `UpdateError`: `NoAsset`, `DigestMismatch`, `VersionChanged(String)`, con testo in `Display`.
- In `security`: `pub fn sha256_bytes(data: &[u8]) -> [u8; 32]`, riesportata accanto a `sha256_file`.

- [x] Aggiungere al fixture `SAMPLE` dei test di `update.rs` un asset `RustTaskManager-0.9.0-x64.exe` con `browser_download_url` sotto `DOWNLOAD_PREFIX`, `size` e `digest` `sha256:` più 64 cifre, e un asset `arm64` senza `digest`.
- [x] Scrivere i test, che devono fallire:
  - `parses_assets_with_digest`: `release.assets` contiene l'asset x64 con `sha256 == Some(bytes attesi)` e quello arm64 con `sha256 == None`.
  - `exe_asset_name_matches_packaging`: `exe_asset_name("0.4.0", "arm64") == "RustTaskManager-0.4.0-arm64.exe"`.
  - `picks_the_exe_for_the_arch`: `exe_asset(&r, "x64")` è Ok; `exe_asset(&r, "arm64")` è `Err(NoAsset)` (manca il digest).
  - `rejects_foreign_or_oversized_assets`: indirizzo di un altro repository, digest malformato (`sha256:xyz`, `md5:…`), `size` oltre `MAX_EXE_BYTES` danno `Err(NoAsset)`.
  - `verifies_downloaded_bytes`: `verify_exe(b"MZ..", &sha256_bytes(b"MZ.."))` è Ok; impronta diversa dà `DigestMismatch`; byte che non iniziano con `MZ` danno `BadResponse`.
  - In `hash.rs`, `sha256_of_abc`: `sha256_hex(&sha256_bytes(b"abc")) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"`.
- [x] Eseguire `cargo nextest run -p rtm-core update hash`: i nuovi test falliscono (non compilano).
- [x] Implementare le interfacce sopra. `sha256_bytes` riusa `sha256_reader` su un `Cursor`. L'host del download si ricava togliendo `https://` e tagliando al primo `/`. Aggiornare il commento del modulo: "scarica solo l'exe, e solo su richiesta dell'helper di aggiornamento".
- [x] Eseguire `cargo nextest run -p rtm-core`: tutto verde. Il test esistente `live_check_reaches_github` resta `#[ignore]`.
- [x] Commit: `Read release assets and verify downloaded executables`.

## Task 2: Pacchetto e release pubblicano l'exe singolo

**File:**
- Modifica: `xtask/src/package.rs`
- Modifica: `.github/workflows/release.yml`

**Interfacce:**
- Usa: il nome `RustTaskManager-<versione>-<arch>.exe` dei vincoli globali.
- Produce: `pub fn exe_name(version: &str, arch: Arch) -> String` in `package.rs`, accanto a `zip_name`; il file `target/package/RustTaskManager-<versione>-<arch>.exe`.

- [x] Scrivere il test `exe_name_matches_the_updater` in `package.rs`: `exe_name("0.4.0", Arch::X64) == "RustTaskManager-0.4.0-x64.exe"` e lo stesso per arm64 (usare il tipo di architettura che `zip_name` usa già).
- [x] Eseguire `cargo nextest run -p xtask exe_name`: fallisce.
- [x] Implementare `exe_name` e copiare `rtm.exe` in `target/package/<exe_name>` durante `package`, prima di cancellare la cartella di staging.
- [x] In `release.yml`: aggiungere `target/package/RustTaskManager-*.exe` ai `path` dell'upload-artifact; aggiungere `dist/*.exe` a `gh release create`; aggiungere gli exe all'elenco degli asset nelle note della release.
- [x] Eseguire `cargo nextest run -p xtask` e `cargo xtask package --target x64 --version 0.0.0-test` (se serve, senza `--skip-build`): in `target/package/` ci sono zip, `.sha256` ed exe. Cancellare poi i file di prova.
- [x] Commit: `Publish the bare executable with each release`.

## Task 3: Helper elevato `--update-elevated`

**File:**
- Crea: `crates/rtm-ui/src/integration/self_update.rs`
- Modifica: `crates/rtm-ui/src/integration/mod.rs` (dichiarazione del modulo)
- Modifica: `crates/rtm-ui/src/integration/args.rs`
- Modifica: `crates/rtm-ui/src/window.rs` (`run()`)

**Interfacce:**
- Usa: `update::{fetch_latest, exe_asset, current_arch, download_exe, is_newer}` del task 1; `install::{install_dir, installed_exe, is_running_installed, schedule_delete_at_reboot}`.
- Produce:
  - `LaunchArgs` acquista `pub update_elevated: Option<String>` (`--update-elevated <versione>` oppure `--update-elevated=<versione>`) e `pub updated: bool` (`--updated`). Entrambi vengono azzerati quando `via_ifeo` è vero, come gli altri flag degli helper.
  - `#[repr(i32)] pub enum UpdateFailure { NotInstalled = 20, Network = 21, NoAsset = 22, Digest = 23, VersionChanged = 24, Replace = 25 }` con `pub fn code(self) -> i32` e `pub fn from_code(code: u32) -> Option<Self>`.
  - `pub fn run_update_elevated(version: &str) -> i32`: 0 se riuscito, altrimenti `UpdateFailure::code`.
  - `pub fn swap_exe(dir: &Path, new_exe: &[u8]) -> io::Result<()>`: scrive `dir\update\rtm.exe.new`, rinomina `dir\rtm.exe` in `dir\rtm.exe.old` (se un `.old` vecchio non si cancella, usa `rtm.exe.old-<secondi unix>`), rinomina il nuovo in `dir\rtm.exe`, cancella `dir\update`. Se l'ultima rinomina fallisce, rimette il vecchio exe al suo posto.
  - In `window.rs::run()`, prima di ogni finestra e del lock d'istanza: `if let Some(version) = &launch_args.update_elevated { std::process::exit(self_update::run_update_elevated(version)) }`.

- [x] Scrivere i test, che devono fallire:
  - in `args.rs`: `parses_update_helper_flags` (`--update-elevated 0.4.0` e `--update-elevated=0.4.0` danno `Some("0.4.0")`; `--updated` dà `updated == true`); `ifeo_launch_ignores_update_flags`.
  - in `self_update.rs`, su una cartella temporanea: `swap_replaces_the_exe` (dopo lo scambio `rtm.exe` contiene i byte nuovi, `rtm.exe.old` quelli vecchi, `update\` non esiste); `swap_survives_a_stale_old_exe` (un `rtm.exe.old` già presente e aperto senza condivisione in cancellazione: lo scambio riesce e il vecchio exe finisce in `rtm.exe.old-<n>`); `swap_rolls_back_when_staging_fails` (se `update` è un file e non una cartella, `swap_exe` dà errore e `rtm.exe` è intatto); `failure_codes_round_trip` (`from_code(f.code() as u32) == Some(f)` per ogni variante, `from_code(0) == None`).
- [x] Eseguire `cargo nextest run -p rtm-ui args self_update`: falliscono.
- [x] Implementare. Ordine di `run_update_elevated`:
  1. l'exe in esecuzione è quello installato (`is_running_installed`), altrimenti `NotInstalled`;
  2. `fetch_latest`; se `release.version != version`, `VersionChanged`; se non è più nuova di `CARGO_PKG_VERSION`, `VersionChanged`;
  3. `exe_asset(&release, current_arch())`, poi `download_exe`, con le mappature su `Network`, `NoAsset`, `Digest`;
  4. `swap_exe(&install_dir, &bytes)`, altrimenti `Replace`;
  5. `schedule_delete_at_reboot` sul file `.old` appena creato; ritorno 0.
  Ogni passo scrive una riga nel log esistente, se ce n'è uno.
- [x] Eseguire `cargo nextest run -p rtm-ui`: verde.
- [x] Commit: `Add the elevated update helper`.

## Task 4: Flusso al clic: avvio dell'helper, riavvio, messaggi

**File:**
- Modifica: `crates/rtm-ui/src/integration/self_update.rs`
- Modifica: `crates/rtm-ui/src/integration/ifeo.rs` (timeout dell'helper)
- Modifica: `crates/rtm-ui/src/commands.rs`, `crates/rtm-ui/src/app.rs`, `crates/rtm-ui/src/app_phase5a.rs`
- Modifica: `crates/rtm-ui/src/strings.rs` (solo inglese e italiano; gli altri file li completa il task 7)

**Interfacce:**
- Usa: `run_update_elevated`, `UpdateFailure` e `LaunchArgs::updated` del task 3; `ElevatedWork::try_begin`; `install::{relaunch_arguments, launch_installed, report}` (rendere `pub(super)` ciò che serve).
- Produce:
  - `pub(super) fn run_elevated_helper_with_timeout(owner: HWND, arguments: &str, timeout_ms: u32) -> Result<(), u32>` in `ifeo.rs`; `run_elevated_helper` la chiama con `HELPER_TIMEOUT_MS`.
  - `const UPDATE_HELPER_TIMEOUT_MS: u32 = 180_000` in `self_update.rs`.
  - `pub fn install_update_from_ui(owner: HWND, language: Language, version: String, in_tray: bool)`: su un thread di lavoro avvia l'helper; con successo lancia `installed_exe()` non elevato con `relaunch_arguments(<questo processo>, in_tray)` più ` --updated` e chiude l'app con lo stesso percorso della voce Esci del menu dell'area di notifica; con `ERROR_CANCELLED` non fa nulla; con un altro codice mostra `report(…, Key::UpdateInstallFailedTitle, <motivo>)`. Alla fine avvisa la finestra (stesso meccanismo di `post_settings_refresh`) perché `UpdateState` esca dallo stato "in corso" e, se l'helper ha fallito (non per UAC annullato), imposti `failed = true`: da lì gli avvisi aprono la pagina della release.
  - `Command::InstallUpdate`, gestito in `p5_execute`: se c'è una versione disponibile e nessun aggiornamento in corso, segna `installing = true` e chiama `install_update_from_ui`.
  - `UpdateState` acquista `installing: bool` e `failed: bool`; accessori `update_installing()` e `update_failed()`.
  - `App::new` con `args.updated`: nota della barra di stato `Key::UpdateDone` con `{version}` = `CARGO_PKG_VERSION`.
  - Barra di stato (`app.rs`, clic a :1335): copia installata e `!update_failed()` → `Command::InstallUpdate`; altrimenti `Command::OpenUpdatePage`. Testo della nota: `UpdateInstalling` durante l'aggiornamento, `UpdateAvailableInstall` per la copia installata, `UpdateAvailable` (quello di oggi) per la copia portatile o dopo un errore.
- Nuove `Key` (inglese, italiano):
  - `UpdateAvailableInstall`: "Version {version} is available: click here to update" / "Versione {version} disponibile: fai clic qui per aggiornare"
  - `UpdateInstalling`: "Updating…" / "Aggiornamento in corso…"
  - `UpdateDone`: "Updated to version {version}" / "Aggiornato alla versione {version}"
  - `UpdateInstallFailedTitle`: "The update could not be installed" / "Non è stato possibile installare l'aggiornamento"
  - `UpdateErrorNetwork`: "The download failed. Check the connection and try again." / "Il download non è riuscito. Controlla la connessione e riprova."
  - `UpdateErrorVerify`: "The downloaded file did not match the release and was discarded." / "Il file scaricato non corrisponde alla release ed è stato scartato."
  - `UpdateErrorVersion`: "A newer release appeared in the meantime. Check for updates again." / "Nel frattempo è uscita un'altra versione. Controlla di nuovo gli aggiornamenti."
  - `UpdateErrorReplace`: "The program file could not be replaced. The current version is still installed." / "Non è stato possibile sostituire il file del programma. La versione attuale è ancora installata."
  - `UpdateErrorOther`: "Unexpected error (code {error})." / "Errore imprevisto (codice {error})."
  - Mappatura: `Network` → `UpdateErrorNetwork`; `NoAsset`, `Digest` → `UpdateErrorVerify`; `VersionChanged` → `UpdateErrorVersion`; `Replace` → `UpdateErrorReplace`; `NotInstalled`, timeout e altri → `UpdateErrorOther`.
- [x] Scrivere i test, che devono fallire: `failure_messages_cover_every_code` in `self_update.rs` (ogni `UpdateFailure` e un codice sconosciuto danno la `Key` della mappatura sopra); in `app_phase5a.rs`, se esistono test di `UpdateState`, `install_update_marks_installing_once` (un secondo `InstallUpdate` mentre `installing` è vero non avvia nulla). Se `p5_execute` non è testabile senza finestra, estrarre la decisione in `fn should_start_install(state: &UpdateState) -> bool` e testare quella.
- [x] Eseguire `cargo nextest run -p rtm-ui self_update app_phase5a`: falliscono.
- [x] Implementare. Nelle tabelle delle altre 8 lingue aggiungere per ora il testo inglese come segnaposto, nella posizione giusta, così i test di `strings.rs` passano; il task 7 lo sostituisce.
- [x] Eseguire tutta la suite, `cargo clippy` e `cargo build --release -p rtm`: verde, exe sotto i 3 MB.
- [x] Commit: `Install updates from the status bar with one click`.

## Task 5: Fumetto nell'area di notifica

**File:**
- Modifica: `crates/rtm-ui/src/integration/tray.rs`
- Modifica: `crates/rtm-ui/src/window.rs` (gestione di `TRAY_CALLBACK`)
- Modifica: `crates/rtm-ui/src/app.rs`, `crates/rtm-ui/src/app_phase5a.rs`
- Modifica: `crates/rtm-ui/src/settings.rs`
- Modifica: `crates/rtm-ui/src/strings.rs`

**Interfacce:**
- Usa: `Command::InstallUpdate` del task 4.
- Produce:
  - `TrayIcon::show_balloon(&mut self, title: &str, text: &str)`: `NIM_MODIFY` con `NIF_INFO`, `szInfoTitle`, `szInfo` (testo troncato alla lunghezza del buffer), `dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME`.
  - In `window.rs`, `NIN_BALLOONUSERCLICK` (0x0405) → `with_app(hwnd, App::balloon_clicked)`.
  - `App::balloon_clicked(&mut self)`: esegue `Command::InstallUpdate` se c'è una versione disponibile.
  - `Settings` acquista `pub update_notified: String` (default vuoto), letto e scritto come `[updates] notified=<versione>`.
  - In `p5_update_result`, ramo `Newer`: se la copia è installata e `release.version != settings.update_notified`, mostra il fumetto e salva `update_notified = release.version`.
- Nuove `Key`: `UpdateBalloonTitle`: "RustTaskManager {version} is available" / "È disponibile RustTaskManager {version}"; `UpdateBalloonBody`: "Click here to update." / "Fai clic qui per aggiornare."
- [x] Scrivere i test, che devono fallire: in `settings.rs`, estendere il test di andata e ritorno con `update_notified = "0.4.0"`; in `app_phase5a.rs`, `fn should_announce(installed: bool, version: &str, notified: &str) -> bool` con `announces_each_version_once` (vero solo se installata e `version != notified`).
- [x] Eseguire `cargo nextest run -p rtm-ui settings app_phase5a`: falliscono.
- [x] Implementare, con testo inglese come segnaposto nelle altre 8 lingue.
- [x] Eseguire tutta la suite e `cargo clippy`: verde.
- [x] Commit: `Announce new versions with a tray notification`.

## Task 6: Riga delle Impostazioni

**File:**
- Modifica: `crates/rtm-ui/src/views/settings.rs`
- Modifica: `crates/rtm-ui/src/app.rs` (costruzione di `SettingsState`)
- Modifica: `crates/rtm-ui/src/strings.rs`

**Interfacce:**
- Usa: `Command::InstallUpdate`, `Command::OpenUpdatePage`.
- Produce:
  - `SettingsState` acquista `update_in_place: bool` (copia installata) e `update_version: Option<String>`.
  - Riga `CheckUpdatesNow` con aggiornamento disponibile: copia installata → `Control::Button(Key::UpdateInstallButton)` con `{version}` e `Command::InstallUpdate`; copia portatile → come oggi (`UpdateDownload`, `OpenUpdatePage`). Disabilitata mentre l'aggiornamento è in corso.
  - Nuova riga `SettingId::UpdateNotes` nella sezione `Privacy`, subito dopo `CheckUpdatesNow`: titolo `SettingUpdateNotesTitle`, descrizione `SettingUpdateNotesDesc`, `Control::Button(Key::UpdateNotesButton)`, `Command::OpenUpdatePage`, abilitata solo con un aggiornamento disponibile.
- Nuove `Key`: `UpdateInstallButton`: "Install version {version}" / "Installa la versione {version}"; `SettingUpdateNotesTitle`: "What's new" / "Novità"; `SettingUpdateNotesDesc`: "Open the release page with the list of changes." / "Apri la pagina della release con l'elenco delle modifiche."; `UpdateNotesButton`: "Open" / "Apri".
- Aggiornare `SettingUpdatesDesc` e `SettingUpdatesNowDesc` (inglese e italiano) se dicono che l'app non scarica mai nulla: nuova frase "Downloads only when you click Update." / "Scarica solo quando fai clic su Aggiorna."
- [x] Scrivere i test, che devono fallire, accanto a quelli esistenti (circa :2205): `installed_copy_offers_install_button` (`control_for` e il comando della riga per copia installata con aggiornamento); `portable_copy_keeps_release_page`; `release_notes_row_needs_an_update` (disabilitata senza aggiornamento, `OpenUpdatePage` con).
- [x] Eseguire `cargo nextest run -p rtm-ui views::settings`: falliscono.
- [x] Implementare, con testo inglese come segnaposto nelle altre 8 lingue.
- [x] Eseguire tutta la suite e `cargo clippy`: verde.
- [x] Commit: `Offer the update install in Settings`.

## Task 7: Traduzioni e documentazione

**File:**
- Modifica: `crates/rtm-ui/src/strings/{de,es,fr,ja,ko,pt_br,ru,zh_hans}.rs`
- Modifica: `README.md`, `CHANGELOG.md`, `docs/release.md`

- [x] Tradurre con Codex (`gpt-6.1-terra`, `medium`) tutte le `Key` nuove o cambiate nei task 4-6, dall'inglese alle 8 lingue, tono delle stringhe esistenti, lasciando intatti `{version}`, `{error}` e il nome RustTaskManager. Sostituire i segnaposto inglesi.
- [x] Eseguire `cargo nextest run -p rtm-ui strings`: verde (stesse lunghezze, nessuna voce vuota, nessun `?` tra lettere).
- [x] Aggiornare README e `docs/release.md`: la frase "non scarica mai nulla" diventa "scarica l'aggiornamento solo quando fai clic su Aggiorna, e ne controlla l'impronta"; `docs/release.md` spiega che ogni release pubblica anche gli exe singoli e che l'app installata li usa.
- [x] Aggiungere a `CHANGELOG.md`, nella sezione della prossima versione, la voce sull'aggiornamento con un clic e sul fumetto.
- [x] Commit: `Translate and document one-click updates`.

## Task 8: Verifica finale

- [x] Eseguire `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --quiet -- -D warnings`, `cargo nextest run --workspace`, `cargo build --release -p rtm`: tutto verde, exe sotto i 3 MB.
- [x] Eseguire a mano l'helper: da una copia non installata `rtm.exe --update-elevated 9.9.9` esce subito con il codice 20 (`NotInstalled`) senza scaricare nulla; la lettura della release pubblica è confermata dal test `live_check_reaches_github`. La prova con una copia installata si fa insieme alla prova completa qui sotto.
- [ ] Prova dal vivo dell'utente: annullare l'UAC dopo il clic sul fumetto e controllare che non cambi nulla (i processi avviati da Claude sono già elevati e non mostrano l'UAC).
- [ ] Prova completa dopo la prima release con gli exe: installare quella versione, pubblicarne una successiva, aggiornare dal fumetto, dalla barra di stato e dalle Impostazioni, controllare il riavvio nell'area di notifica e la nota "Aggiornato alla versione X".
