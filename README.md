# RustTaskManager

RustTaskManager è un task manager nativo per Windows 10 e 11, scritto in Rust. Punta su avvio rapido, poca memoria e un'interfaccia che resta reattiva anche sotto carico. È un solo eseguibile (`rtm.exe`) senza dipendenze da installare: serve sia come interfaccia grafica sia come strumento da riga di comando.

## Funzioni

L'interfaccia è in italiano e ha cinque schede (`Ctrl+1` ... `Ctrl+5`, `Ctrl+Tab` per passare alla successiva).

**Processi**
- Vista ad `Albero` o ad `Elenco`, con i processi raggruppati in `App`, `Processi in background` e `Processi di Windows`.
- Colonne configurabili (ordinabili, ridimensionabili, spostabili): `Nome`, `Stato`, `CPU`, `Memoria`, `I/O`, `GPU`, `PID`, `Processo padre`, `Sessione`, `Descrizione`, `Autore`, `Versione`, `Firma`, `Percorso`, `Riga di comando`, `Thread`, `Handle`, `Set di lavoro`, `Picco set di lavoro`, `Letture I/O`, `Scritture I/O`, `Tempo CPU`, `Titolo finestra`.
- Azioni: `Termina attività`, `Termina albero dei processi`, termina tutte le istanze, `Sospendi` / `Riprendi`, `Riavvia`, `Priorità`, `Affinità…`, `Modalità efficienza`, `Apri percorso file`, `Proprietà`, `Copia riga di comando`, `Crea file di dump`, `Seleziona finestra`. I processi protetti da Windows e RustTaskManager stesso sono esclusi.
- Ricerca (`Ctrl+F`) e `Velocità aggiornamento` regolabile (0,5 s, 1 s, 2 s, 5 s, `In pausa`).
- Menu `Utenti` con le sessioni di Windows (`Disconnetti`, `Disconnetti utente`).
- `Ricorda per questo programma…`: salva priorità, affinità e modalità efficienza come regola, applicata ogni volta che il programma si avvia mentre RustTaskManager è in esecuzione. Le regole si gestiscono da `Regole…`.

**Prestazioni**
- Grafici in tempo reale di `CPU` (con vista per core), `Memoria` (con la composizione: in uso, impegnata, standby, modificata, libera, pool di paging, compressa), `Disco`, `Rete` e `GPU` (memoria dedicata e condivisa, motori, temperatura quando disponibile).

**Diagnosi**
- Cronologia degli ultimi 60 minuti, con cursore e dettagli per processo.
- `Problemi rilevati`: processi che usano un core intero da tempo, memoria o handle in crescita costante, finestre che non rispondono, memoria impegnata o libera ai limiti, paginazione intensa, disco o GPU saturi, ciascuno con un suggerimento.
- `Chi usa…`: trascina un file per vedere quali programmi lo tengono aperto, oppure cerca il proprietario di una porta.
- `Registra cronologia in background`: continua a campionare (ogni 5 s) anche con la finestra nascosta.

**Avvio**
- Elenco degli elementi di avvio da registro (utente e computer, anche `RunOnce`), cartella `Esecuzione automatica`, app dello Store, attività pianificate e servizi.
- `Abilita` / `Disabilita`, `Copia comando`, `Gestisci in Servizi`.
- `Impatto all'avvio` (`Alto`, `Medio`, `Basso`): misurato quando RustTaskManager stesso parte con Windows, quindi compare solo dopo almeno un avvio con questa opzione.

**Servizi**
- Elenco con `Nome visualizzato`, `Stato`, `Tipo di avvio`, `Processo host`, `Account`, dipendenze (`Dipende da` / `Richiesto da`) e filtro `Solo non Microsoft`.
- `Avvia`, `Arresta`, `Riavvia`, cambio del `Tipo di avvio`, `Vai al processo`, `Apri Servizi`. Prima di arrestare o disabilitare un servizio viene chiesta conferma.

**Palette comandi** (`Ctrl+K`): cerca comandi e processi; digita `port` per trovare il proprietario di una porta o `kill` per terminare i processi con un dato nome o PID.

**Altro**
- `Modalità compatta`: pannello piccolo, sempre in primo piano, con CPU, memoria e i cinque processi più pesanti. `Esc` o doppio clic tornano alla vista normale.
- Icona nell'area di notifica con un grafico della CPU in tempo reale (`Mostra`, `Esci`); `Riduci a icona nell'area di notifica`.
- `Avvia con Windows (nell'area di notifica)`.
- `Sempre in primo piano`, `Riavvia Esplora risorse`, `Riavvia come amministratore`, `Esegui nuova attività…`.
- `Sostituisci Gestione attività di Windows`: registra `rtm.exe` come debugger di `taskmgr.exe` tramite Image File Execution Options (`HKLM`), così `Ctrl+Maiusc+Esc` e il menu della barra delle applicazioni aprono RustTaskManager. Si annulla dallo stesso menu. Richiede privilegi di amministratore e un `rtm.exe` in una cartella protetta su un disco locale, ad esempio `C:\Program Files\RustTaskManager\`.

### Scorciatoie da tastiera

| Tasti | Azione |
| --- | --- |
| `Ctrl+K` | Palette comandi |
| `Ctrl+F` oppure `/` | Cerca |
| `Esc` | Cancella la ricerca (in modalità compatta torna alla vista normale) |
| `Tab` | Passa tra ricerca e tabella |
| `Ctrl+1` ... `Ctrl+5` | Scheda Processi, Prestazioni, Diagnosi, Avvio, Servizi |
| `Ctrl+Tab` | Scheda successiva |
| `F5` | Aggiorna ora |
| `Del` | Termina attività |
| `Maiusc+Del` | Termina albero dei processi |
| `Frecce`, `Home`, `Fine`, `Pag↑`, `Pag↓`, `Spazio` | Navigazione nella tabella; `Spazio` espande o comprime |
| `Tasto menu` oppure `Maiusc+F10` | Menu contestuale |
| `F10` | Altre opzioni |
| `C` | Vista CPU per core (Prestazioni) |

## Riga di comando

`rtm.exe` senza argomenti apre la finestra. Con un comando stampa nella console e termina.

```text
rtm list [--sort cpu|mem|io|name|pid] [--top N] [--all] [--json]
rtm kill <nome|pid> [--tree] [--force] [--yes]
rtm who-uses <file> [--json]
rtm port <numero> [--json]
rtm export [--json] [--out <file>]
rtm help
```

- `list` campiona i processi per 500 ms e stampa CPU, memoria e I/O (`--all` include il processo di inattività).
- `kill` chiude i processi con quel PID o nome (con o senza `.exe`); senza `--force` invia prima `WM_CLOSE`. I processi protetti e `rtm` stesso sono rifiutati.
- `who-uses` elenca i processi che tengono aperto un file (Restart Manager di Windows).
- `port` elenca i socket TCP e UDP su una porta locale.
- `export` salva un'istantanea di sistema e processi, utile da allegare a una richiesta di assistenza.
- Codici di uscita: `0` riuscito, `1` errore, `2` uso errato. L'aiuto del comando è in inglese.

## Misure

Misurate con `cargo xtask bench` il 16/12/2026 su Ryzen 5 3600 (12 processori logici), Windows 10 build 19045, avvii a caldo, confrontate con Gestione attività di Windows (`Taskmgr.exe`) misurata con lo stesso strumento. Le cifre di `rtm.exe` sono quelle della finestra a riposo della fase 0 (non ancora le cinque schede complete): vanno rifatte sulla versione finale (`docs/bench.md`).

| Misura | RustTaskManager | Gestione attività |
| --- | ---: | ---: |
| Dimensione dell'eseguibile | 1,72 MiB (211 KiB nella misura della fase 0) | 1,29 MiB |
| Tempo fino alla finestra visibile (mediana) | 15,6 ms | 42,2 ms |
| Memoria privata | 1,58 MiB | 39,8 MiB |
| Set di lavoro | 8,57 MiB | 64,1 MiB |
| CPU media (normalizzata sulla macchina) | 0,013% | 0,566% |

## Requisiti

- Windows 10 (1809 o successivo) o Windows 11, x64 o ARM64.
- Nessun privilegio per l'uso normale. Servono privilegi di amministratore per alcune operazioni: agire su servizi e processi di altri account, leggere o modificare gli elementi di avvio del computer, sostituire Gestione attività di Windows. Dove serve, `Riavvia come amministratore` rilancia il programma con i privilegi necessari.

## Installazione

Scarica lo zip della versione (`RustTaskManager-<versione>-x64.zip` oppure `...-arm64.zip`) dalla pagina delle release, verifica l'impronta con il file `.sha256` accanto e copia `rtm.exe` dove preferisci. È portabile: non scrive nel registro né installa nulla, salvo le opzioni che attivi tu (avvio con Windows, sostituzione di Gestione attività). I manifest per winget sono in `packaging/winget/` (la pubblicazione richiede un indirizzo di scarico pubblico).

Gli eseguibili non sono ancora firmati: SmartScreen può mostrare un avviso al primo avvio.

## Compilazione, misure e pacchetto

Su Windows, con Rustup (la versione di Rust è fissata in `rust-toolchain.toml`) e i Build Tools di Visual Studio per C++ con Windows SDK:

```powershell
cargo build --workspace
cargo build --release -p rtm
.\target\release\rtm.exe
```

Controlli come in CI:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace --profile ci   # oppure: cargo test --workspace
```

Banco di misura (compila e misura `rtm.exe`, cinque avvii a caldo e 60 secondi di campionamento di memoria e CPU; per misurare Gestione attività usa un terminale con privilegi di amministratore dopo aver chiuso eventuali istanze aperte):

```powershell
cargo xtask bench
cargo xtask bench --runs 3 --secs 5 --out misure.md
cargo xtask bench --exe .\percorso\app.exe
cargo xtask bench --taskmgr
cargo xtask stress --cpu --memory
cargo xtask bench --help
```

Pacchetto portabile:

```powershell
cargo xtask package                      # target\package\RustTaskManager-<versione>-x64.zip + .sha256
cargo xtask package --target aarch64     # ARM64 (richiede il target Rust e gli strumenti MSVC ARM64)
cargo xtask package --winget             # compila, impacchetta e compila i manifest winget
```

Lo zip contiene `rtm.exe`, `README.md`, `LICENSE-MIT` e `LICENSE-APACHE` ed è creato con `tar.exe` (incluso in Windows 10 1803 e successivi). La versione predefinita è quella del workspace in `Cargo.toml`. Le release si creano su GitHub spingendo un tag `v*` (`.github/workflows/release.yml`): la CI compila x64 e ARM64, esegue i test su x64 e prepara una bozza di release con gli zip e le impronte.

## Privacy

- Nessuna telemetria: il programma non invia statistiche d'uso, rapporti di errore né identificatori.
- Oggi RustTaskManager non apre nessuna connessione di rete. Il codice per due funzioni facoltative è previsto, con queste regole:
  - il controllo di un file su VirusTotal (modulo presente in `rtm-core`, non ancora collegato all'interfaccia) invierebbe solo l'impronta SHA-256 del file, mai il file, con la chiave API personale dell'utente, conservata cifrata con DPAPI (utilizzabile solo dallo stesso utente Windows sullo stesso computer); resterebbe disattivato di serie;
  - il controllo degli aggiornamenti non esiste ancora; se verrà aggiunto sarà attivabile solo dall'utente e consisterà in una richiesta alle API delle release di GitHub.
- Impostazioni e regole sono salvate in `%APPDATA%\RustTaskManager` (`settings.ini`, `rules.ini`, `startup-impact.ini`). I file di dump creati con `Crea file di dump` vanno in `%LOCALAPPDATA%\RustTaskManager\Dumps`.

## Licenza

MIT oppure Apache-2.0, a tua scelta (`LICENSE-MIT`, `LICENSE-APACHE`).

[Piano di lavoro](docs/plans/rust-task-manager-plan.md)
