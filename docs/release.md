# Pubblicare una release

Il repository del codice (`Franz-89/RustTaskManager`) resta **privato**. Le release si pubblicano in un repository **pubblico separato**, `Franz-89/RustTaskManager-releases`, che contiene solo i file delle release. La CI del repository privato compila, impacchetta e carica gli zip nel repository pubblico con un token dedicato.

Il nome del repository pubblico compare in pochi punti, da cambiare insieme se serve:

- `.github/workflows/release.yml`: variabile `RELEASES_REPO`.
- `crates/rtm-core/src/update.rs`: macro `releases_repo!`.
- `xtask/src/package.rs`: costante `RELEASES_REPO_URL`.
- `packaging/winget/Franz-89.RustTaskManager.locale.en-US.yaml`: `PackageUrl` e `LicenseUrl`.
- `README.md` (installazione e privacy).

## Impostazione una tantum

1. Crea il repository pubblico `Franz-89/RustTaskManager-releases` su GitHub, con un ramo `main` già inizializzato (serve almeno un commit: i tag delle release vengono creati sul ramo predefinito).
2. Aggiungi al repository pubblico un `README.md` che dice che contiene solo i binari delle release (il codice sorgente non è pubblico) e indica la licenza (MIT oppure Apache-2.0), insieme ai file `LICENSE-MIT` e `LICENSE-APACHE` copiati da questo repository. Il manifest winget punta a `LICENSE-MIT` sul ramo `main`.
3. Crea un token fine-grained (Impostazioni dell'account, Developer settings, Personal access tokens, Fine-grained tokens):
   - Resource owner: il tuo account.
   - Repository access: solo `Franz-89/RustTaskManager-releases`.
   - Permessi del repository: `Contents: Read and write` (e nient'altro; `Metadata: Read` viene aggiunto da GitHub).
   - Scadenza: scegline una (per esempio 1 anno) e segna la data: alla scadenza le release falliranno finché non rinnovi il token e il secret.
4. Nel repository privato, `Settings`, `Secrets and variables`, `Actions`, `New repository secret`: nome `RELEASES_TOKEN`, valore il token appena creato. Se il secret manca, il job di pubblicazione si ferma subito con un messaggio chiaro.

Le firme del codice sono disattivate per scelta (nessun certificato per ora): gli `.exe` non sono firmati e SmartScreen può mostrare un avviso al primo avvio. I passaggi di firma restano in `release.yml` con `if: false`.

## Come fare una release

1. Alza la versione in `Cargo.toml` (`[workspace.package] version`) e aggiorna `Cargo.lock` (`cargo check`).
2. Aggiorna `CHANGELOG.md` con una sezione `## [X.Y.Z]` (oppure `## X.Y.Z`) che elenca le novità per gli utenti. Il file non esiste ancora: crealo alla prima release. Se la sezione manca, le note contengono solo l'elenco dei file da scaricare.
3. Fai commit e push, poi crea e invia il tag: `git tag vX.Y.Z` e `git push origin vX.Y.Z`.
4. La CI (`Release`) esegue i test, compila x64 e ARM64 e pubblica la release nel repository pubblico come release normale (non bozza).
5. Prova manuale: `Actions`, `Release`, `Run workflow`, con la versione. Crea una **bozza** nel repository pubblico, da rivedere e pubblicare a mano.
6. Facoltativo, per winget: scarica gli zip e i `.sha256` in `target\package` e esegui `cargo xtask package --manifests-only --version X.Y.Z`, poi invia i manifest in `target\package\winget\X.Y.Z` a `microsoft/winget-pkgs` (vedi `packaging/winget/README.md`).

## Note di release

Le note sono generate dal workflow: la sezione di `CHANGELOG.md` per quella versione, più un elenco fisso dei file e l'avviso su SmartScreen. Non si usa `--generate-notes`: leggerebbe il repository privato e pubblicherebbe titoli e link delle sue pull request.

## Cosa diventa pubblico e cosa resta privato

Pubblico, nel repository delle release:

- gli zip x64 e ARM64 con `rtm.exe`, `README.md` e le licenze;
- le impronte SHA-256;
- le note di release (testo di `CHANGELOG.md` e l'elenco dei file);
- il nome del tag e la data.

Privato:

- il codice sorgente e la cronologia dei commit;
- issue, pull request e discussioni;
- i log della CI e i secret (il token `RELEASES_TOKEN` non compare nei log).

Chi scarica un `rtm.exe` può comunque ispezionarlo come qualsiasi binario.

## Come arrivano gli aggiornamenti agli utenti

- **Verifica aggiornamenti** (facoltativa, spenta di serie): all'avvio e al massimo una volta al giorno il programma chiede a `api.github.com` l'ultima release di `Franz-89/RustTaskManager-releases` e, se è più recente, mostra un avviso con il link alla pagina della release. Non scarica né installa nulla.
- **winget**: dopo l'accettazione dei manifest in `microsoft/winget-pkgs`, `winget install Franz-89.RustTaskManager` e `winget upgrade` installano la versione portabile con il comando `rtm`. Ogni versione richiede un nuovo invio dei manifest.
- **Download manuale**: dalla pagina delle release del repository pubblico, verificando l'impronta `.sha256`.
