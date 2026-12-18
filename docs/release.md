# Pubblicare una release

Il repository del codice (`Franz-89/RustTaskManager`) è **pubblico** e ospita anche le release. La CI compila, impacchetta e pubblica gli zip e gli eseguibili singoli direttamente qui, con il `GITHUB_TOKEN` integrato di GitHub Actions: non servono repository separati, token personali né secret.

Il nome del repository compare in pochi punti, da cambiare insieme se serve:

- `crates/rtm-core/src/update.rs`: macro `releases_repo!`.
- `xtask/src/package.rs`: costante `RELEASES_REPO_URL`.
- `packaging/winget/Franz-89.RustTaskManager.locale.en-US.yaml`: `PackageUrl` e `LicenseUrl`.
- `README.md` (installazione e privacy).

## Impostazione

Nessuna impostazione una tantum. Il job di pubblicazione del workflow dichiara da solo il permesso `contents: write`; se il repository limita i permessi del `GITHUB_TOKEN` in `Settings`, `Actions`, `General`, `Workflow permissions`, il permesso dichiarato nel workflow vale comunque, a meno che l'organizzazione non lo vieti.

Le firme del codice sono disattivate per scelta (nessun certificato per ora): gli `.exe` non sono firmati e SmartScreen può mostrare un avviso al primo avvio. I passaggi di firma restano in `release.yml` con `if: false`.

## Come fare una release

1. Alza la versione in `Cargo.toml` (`[workspace.package] version`) e aggiorna `Cargo.lock` (`cargo check`).
2. Aggiorna `CHANGELOG.md` con una sezione `## [X.Y.Z]` (oppure `## X.Y.Z`) che elenca le novità per gli utenti. Il file non esiste ancora: crealo alla prima release. Se la sezione manca, le note contengono solo l'elenco dei file da scaricare.
3. Fai commit e push sul branch di lavoro, apri la pull request verso `main` e fai il merge.
4. Al push su `main` la CI (`Release`) legge la versione in `Cargo.toml`: se il tag `vX.Y.Z` non esiste ancora, esegue i test, compila x64 e ARM64 e pubblica la release in questo repository come release normale (non bozza), creando il tag sul commit di merge. Se il tag esiste già (merge senza aumento di versione) non pubblica nulla e lo scrive nel riepilogo del run.
   In alternativa si può ancora creare e inviare il tag a mano: `git tag vX.Y.Z` e `git push origin vX.Y.Z`.
5. Prova manuale: `Actions`, `Release`, `Run workflow`, con la versione. Crea una **bozza** (con il tag `vX.Y.Z` sul commit selezionato), da rivedere e pubblicare a mano.
6. Facoltativo, per winget: scarica gli zip e i `.sha256` in `target\package` e esegui `cargo xtask package --manifests-only --version X.Y.Z`, poi invia i manifest in `target\package\winget\X.Y.Z` a `microsoft/winget-pkgs` (vedi `packaging/winget/README.md`).

## Note di release

Le note sono generate dal workflow: la sezione di `CHANGELOG.md` per quella versione, più un elenco fisso dei file e l'avviso su SmartScreen. Non si usa `--generate-notes`: le note vengono solo dal changelog, senza titoli e link delle pull request.

## Cosa contiene una release

- gli zip x64 e ARM64 con `rtm.exe`, `README.md` e le licenze;
- gli eseguibili singoli `RustTaskManager-<versione>-x64.exe` e `RustTaskManager-<versione>-arm64.exe`, usati dall'aggiornamento con un clic della copia installata;
- le impronte SHA-256;
- le note di release (testo di `CHANGELOG.md` e l'elenco dei file);
- il nome del tag e la data.

Il codice sorgente è pubblico. I log della CI sono visibili secondo le regole del repository e non contengono secret. Chi scarica un `rtm.exe` può comunque ispezionarlo come qualsiasi binario.

## Come arrivano gli aggiornamenti agli utenti

- **Verifica aggiornamenti** (accesa di serie, si spegne dalle impostazioni):
  - All'avvio e al massimo una volta al giorno il programma chiede a `api.github.com` l'ultima release di `Franz-89/RustTaskManager`. Il controllo periodico non scarica nulla da solo.
  - Per la copia installata, solo il fumetto nell'area di notifica compare una volta per versione; la barra di stato e le Impostazioni continuano invece a mostrare l'aggiornamento finché non viene installato.
  - Quando fai clic per aggiornare (previa conferma UAC), l'app scarica da `github.com` (reindirizzato al server file di GitHub) e nient'altro l'eseguibile singolo pubblicato nella release (`RustTaskManager-<versione>-x64.exe` o `RustTaskManager-<versione>-arm64.exe`), ne verifica l'impronta SHA-256, sostituisce `rtm.exe` e riavvia l'app.
  - Le copie portatili invece aprono la pagina della release nel browser.
- **winget**: dopo l'accettazione dei manifest in `microsoft/winget-pkgs`, `winget install Franz-89.RustTaskManager` e `winget upgrade` installano la versione portabile con il comando `rtm`. Ogni versione richiede un nuovo invio dei manifest.
- **Download manuale**: dalla pagina delle release del repository, verificando l'impronta `.sha256`.
