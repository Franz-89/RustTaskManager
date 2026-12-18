# RustTaskManager

RustTaskManager è un task manager nativo per Windows 10 e 11, scritto in Rust. Punta su avvio rapido, poca memoria e un'interfaccia che resta reattiva anche sotto carico. È un solo eseguibile (`rtm.exe`) senza dipendenze da installare: serve sia come interfaccia grafica sia come strumento da riga di comando.

## Funzioni

L'interfaccia è in italiano e ha cinque schede (`Ctrl+1` ... `Ctrl+5`, `Ctrl+Tab` per passare alla successiva).

**Processi**
- Vista ad `Albero` o ad `Elenco`, con i processi raggruppati in `App`, `Processi in background` e `Processi di Windows`.
- Colonne configurabili (ordinabili, ridimensionabili, spostabili): `Nome`, `Stato`, `CPU`, `Memoria`, `I/O`, `GPU`, `PID`, `Processo padre`, `Sessione`, `Descrizione`, `Autore`, `Versione`, `Firma`, `Percorso`, `Riga di comando`, `Thread`, `Handle`, `Set di lavoro`, `Picco set di lavoro`, `Letture I/O`, `Scritture I/O`, `Tempo CPU`, `Titolo finestra`, `Utente`, `Sicurezza`, `Rete` e `Disco`.
- `Rete` e `Disco` mostrano il traffico di rete e le richieste di I/O sui file di ogni processo, ricavati da Event Tracing for Windows (ETW). Servono privilegi di amministratore (senza, la barra di stato lo segnala) e la raccolta parte solo mentre la colonna è visibile. `Disco` conta le richieste al file system (cache inclusa), come la colonna `Disco` di Gestione attività, non i trasferimenti fisici.
- `Sicurezza` segnala i programmi eseguiti da un percorso scrivibile da qualunque programma dell'utente: cartella temporanea, `AppData`, `Download`, Desktop, Cestino, unità rimovibile o percorso di rete. È un controllo locale sul percorso del file, non un'analisi antivirus.
- Azioni: `Termina attività`, `Termina albero dei processi`, termina tutte le istanze, `Sospendi` / `Riprendi`, `Riavvia`, `Priorità`, `Affinità…`, `Modalità efficienza`, `Apri percorso file`, `Proprietà`, `Copia riga di comando`, `Crea file di dump`, `Seleziona finestra`. I processi protetti da Windows e RustTaskManager stesso sono esclusi.
- Ricerca (`Ctrl+F`) e `Velocità aggiornamento` regolabile (0,5 s, 1 s, 2 s, 5 s, `In pausa`). Nella ricerca `session:<n>` e `user:<nome>` filtrano per sessione e utente (anche insieme a un testo); lo stesso filtro si applica dal menu del tasto destro su un processo.
- Opzione `CPU % per core` nel menu `⋯`: la CPU dei processi è espressa rispetto a un core logico invece che al totale, come in Process Explorer.
- Pannello dei dettagli: `Invio`, doppio clic o `Dettagli` nel menu contestuale lo aprono in basso per il processo selezionato (si ridimensiona trascinando il bordo superiore; `Esc` o la `✕` lo chiudono). Ha tre schede:
  - `Generale`: percorso dell'immagine, riga di comando, cartella di lavoro, autore, versione, firma, impronta SHA-256, un avviso se il programma parte da un percorso insolito, ora di avvio, processo padre, utente e, se richiesto, il risultato di VirusTotal.
  - `Rete`: le connessioni TCP e UDP del processo (indirizzi, porte, stato); con i privilegi di amministratore anche i byte inviati e ricevuti al secondo per connessione (ETW).
  - `Moduli`: le DLL e il file eseguibile caricati (nome, percorso, indirizzo base, dimensione), con filtro e ordinamento per colonna. Per i processi che Windows non lascia leggere, il pannello propone `Riavvia come amministratore`.
- `Controlla su VirusTotal` (menu contestuale): vedi la sezione Privacy. È disponibile solo dopo aver salvato la propria chiave da `VirusTotal…` nel menu ⋯. Per ottenere una chiave, `Ottieni una chiave gratuita…` nella stessa finestra apre la pagina di registrazione di VirusTotal: dopo aver effettuato l'accesso, trovi la chiave sotto `API key` nel menu con il tuo nome in alto a destra.
- Menu `Utenti` con le sessioni di Windows (`Disconnetti`, `Disconnetti utente`).
- `Ricorda per questo programma…`: salva priorità, affinità e modalità efficienza come regola, applicata ogni volta che il programma si avvia mentre RustTaskManager è in esecuzione. Le regole si gestiscono da `Regole…`.

**Prestazioni**
- Grafici in tempo reale di `CPU` (con vista per core), `Memoria` (con la composizione: in uso, impegnata, standby, modificata, libera, pool di paging, compressa), `Disco`, `Rete` e `GPU` (memoria dedicata e condivisa, motori, temperatura quando disponibile).

**Diagnosi**
- Cronologia degli ultimi 60 minuti, con cursore e dettagli per processo.
- `Problemi rilevati`: processi che usano un core intero da tempo, memoria o handle in crescita costante, finestre che non rispondono, memoria impegnata o libera ai limiti, paginazione intensa, disco o GPU saturi, ciascuno con un suggerimento.
- `Chi usa…`: trascina un file per vedere quali programmi lo tengono aperto, oppure cerca il proprietario di una porta.
- Ricerca degli handle: scrivi un testo nel campo accanto a `Sfoglia…` e premi `Trova handle` per elencare i processi che hanno aperto file, chiavi di registro, mutex o altri oggetti il cui nome contiene quel testo. Ogni risultato ha `Mostra` e `Chiudi handle` (chiede conferma: chiudere un handle può far terminare male il programma). Senza privilegi di amministratore i processi che Windows non lascia ispezionare vengono saltati e contati; le named pipe non si possono cercare.
- `Registra cronologia in background`: continua a campionare (ogni 5 s) anche con la finestra nascosta.

**Avvio**
- Elenco degli elementi di avvio da registro (utente e computer, anche `RunOnce`), cartella `Esecuzione automatica`, app dello Store, attività pianificate e servizi.
- `Abilita` / `Disabilita`, `Copia comando`, `Gestisci in Servizi`.
- `Impatto all'avvio` (`Alto`, `Medio`, `Basso`): misurato quando RustTaskManager stesso parte con Windows, quindi compare solo dopo almeno un avvio con questa opzione.

**Servizi**
- Elenco con `Nome visualizzato`, `Stato`, `Tipo di avvio`, `Processo host`, `Account`, dipendenze (`Dipende da` / `Richiesto da`) e filtro `Solo non Microsoft`.
- `Avvia`, `Arresta`, `Riavvia`, cambio del `Tipo di avvio`, `Vai al processo`, `Apri Servizi`. Prima di arrestare o disabilitare un servizio viene chiesta conferma.

**Palette comandi** (`Ctrl+K`): cerca comandi e processi; digita `port` per trovare il proprietario di una porta o `kill` per terminare i processi con un dato nome o PID.

**Impostazioni e tema**
- Pagina `Impostazioni` (ingranaggio in alto a destra, `Ctrl+,`, voce nel menu `⋯` o nella palette; `Esc` o `← Indietro` tornano alla scheda precedente) con sezioni `Generale` (che include il tema), `Integrazione con Windows`, `Monitoraggio`, `Privacy e rete` e `Informazioni`. Ogni modifica vale subito, senza pulsante Salva, e ogni voce ha una breve descrizione.
- `Tema`: `Sistema` (segue Windows, predefinito), `Chiaro` o `Scuro`; il cambio è immediato. Se in Windows è attivo il contrasto elevato, vince sempre quello.
- Spiegazioni dei termini tecnici: un tooltip sulle intestazioni di colonna e un piccolo ⓘ accanto alle etichette tecniche nelle schede e nel pannello dei dettagli.

**Altro**
- `Modalità compatta`: pannello piccolo, sempre in primo piano, con CPU, memoria e i cinque processi più pesanti. `Esc` o doppio clic tornano alla vista normale.
- Icona nell'area di notifica con un grafico della CPU in tempo reale (`Mostra`, `Esci`); `Riduci a icona nell'area di notifica`.
- `Avvia con Windows (nell'area di notifica)`.
- `Sempre in primo piano`, `Riavvia Esplora risorse`, `Riavvia come amministratore`, `Esegui nuova attività…`.
- `Esporta istantanea…` (`Ctrl+S`): salva processi e sistema in un file JSON o di testo, come `rtm export`.
- `Verifica aggiornamenti` e `Verifica ora`: controllo facoltativo delle nuove versioni (vedi Privacy).
- `Sostituisci Gestione attività di Windows`: registra `rtm.exe` come debugger di `taskmgr.exe` tramite Image File Execution Options (`HKLM`), così `Ctrl+Maiusc+Esc` e il menu della barra delle applicazioni aprono RustTaskManager. Si annulla dallo stesso menu. Richiede privilegi di amministratore e un `rtm.exe` in una cartella protetta su un disco locale, ad esempio `C:\Program Files\RustTaskManager\`.

### Scorciatoie da tastiera

| Tasti | Azione |
| --- | --- |
| `Ctrl+K` | Palette comandi |
| `Ctrl+S` | Esporta istantanea |
| `Invio` | Dettagli del processo selezionato |
| `Ctrl+F` oppure `/` | Cerca |
| `Esc` | Cancella la ricerca, poi chiude il pannello dei dettagli (in modalità compatta torna alla vista normale) |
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
rtm list [--sort cpu|mem|io|name|pid] [--top N] [--all] [--per-core] [--json]
rtm kill <nome|pid> [--tree] [--force] [--yes]
rtm who-uses <file> [--json]
rtm port <numero> [--json]
rtm export [--json] [--per-core] [--out <file>]
rtm help
```

- `list` campiona i processi per 500 ms e stampa CPU, memoria e I/O (`--all` include il processo di inattività; `--per-core` esprime la CPU di ogni processo rispetto a un core logico invece che al totale, quindi può superare il 100%).
- `kill` chiude i processi con quel PID o nome (con o senza `.exe`); senza `--force` invia prima `WM_CLOSE`. I processi protetti e `rtm` stesso sono rifiutati.
- `who-uses` elenca i processi che tengono aperto un file (Restart Manager di Windows).
- `port` elenca i socket TCP e UDP su una porta locale.
- `export` salva un'istantanea di sistema e processi, utile da allegare a una richiesta di assistenza.
- Codici di uscita: `0` riuscito, `1` errore, `2` uso errato. L'aiuto del comando è in inglese.

## Misure

Misurate con `cargo xtask bench` il 16/12/2026 su Ryzen 5 3600 (12 processori logici, 32 GB), Windows 10 build 19045, avvii a caldo, scheda `Processi`, a riposo. `Taskmgr.exe` è misurato con lo stesso strumento. Metodo, altre schede e test di carico in [`docs/bench.md`](docs/bench.md).

| Misura | RustTaskManager | Gestione attività |
| --- | ---: | ---: |
| Tempo fino alla finestra visibile (mediana) | 26,6 ms | 42,4 ms |
| Memoria privata | 8,9 MiB | 40,7 MiB |
| Set di lavoro | 23,9 MiB | 66,3 MiB |
| CPU media (normalizzata sulla macchina) | 0,148% | 0,252% |
| Dimensione dell'eseguibile | 2,19 MiB | 1,29 MiB |

Sotto un carico di CPU e memoria generato da `cargo xtask stress` l'interfaccia ha risposto in meno di 11 ms al massimo e senza timeout.

## Requisiti

- Windows 10 (1809 o successivo) o Windows 11, x64 o ARM64.
- Nessun privilegio per l'uso normale. Servono privilegi di amministratore per alcune operazioni: agire su servizi e processi di altri account, leggere o modificare gli elementi di avvio del computer, sostituire Gestione attività di Windows. Dove serve, `Riavvia come amministratore` rilancia il programma con i privilegi necessari.

## Installazione

Scarica lo zip della versione (`RustTaskManager-<versione>-x64.zip` oppure `...-arm64.zip`) dalla pagina delle release (https://github.com/Franz-89/RustTaskManager/releases), verifica l'impronta con il file `.sha256` accanto ed estrai `rtm.exe`.

**Uso portatile.** Puoi eseguire `rtm.exe` da qualsiasi cartella, senza installare nulla: non scrive nel registro, salvo le opzioni che attivi tu. Per attivare l'avvio con Windows o la sostituzione di Gestione attività serve la copia installata; per spegnerle no: anche senza installazione `Impostazioni` permette di disattivare quelle già presenti (per esempio scritte da una versione precedente). Se non vuoi installarlo, scegli `Non ora` nella scheda d'invito: non ricompare per quella versione.

**Installazione dall'exe.** Al primo avvio fuori da `Program Files`, in cima alla finestra compare una scheda `Installa RustTaskManager`, con tre caselle: sostituire Gestione attività di Windows (Ctrl+Shift+Esc), avviare con Windows e creare il collegamento nel menu Start, tutte e tre accese di serie e da spegnere se non le vuoi. `Installa` chiede una sola conferma di amministratore (UAC) e:

- copia `rtm.exe` in `%ProgramFiles%\RustTaskManager\rtm.exe`, per tutti gli utenti del computer;
- crea, se richiesto, il collegamento nel menu Start e le opzioni scelte;
- registra il programma in `Impostazioni > App > App installate`, con la voce di disinstallazione;
- avvia la copia installata e chiude quella da cui hai installato.

Se annulli la richiesta UAC non cambia nulla. L'installazione è sempre disponibile anche da `Impostazioni` (`Ctrl+,`), sezione `Integrazione con Windows`, che mostra se l'app è installata e dove e offre `Installa`, `Aggiorna`, `Ripara` e `Disinstalla`.

**Aggiornare.** Dalla copia installata, quando `Verifica aggiornamenti` trova una versione più recente, puoi aggiornare direttamente con un clic (dal fumetto nell'area di notifica, dalla barra di stato o da `Impostazioni`): dopo la conferma UAC, il programma scarica l'eseguibile singolo da GitHub, ne controlla l'impronta SHA-256, sostituisce `rtm.exe` e si riavvia. Le copie portatili invece aprono la pagina della release nel browser. Se invece avvii manualmente un `rtm.exe` più nuovo della copia installata (o la copia installata non ha un numero di versione, come una copia fatta a mano), la scheda propone `Aggiorna installazione`: l'aggiornamento sostituisce solo l'eseguibile e lascia come sono collegamento, avvio con Windows e sostituzione di Gestione attività. Se la copia installata è in esecuzione (per esempio nell'area di notifica) viene chiusa in modo ordinato e quella nuova riparte, nell'area di notifica se lo era la precedente; se non si chiude, un messaggio chiede di chiuderla e riprovare. Le impostazioni restano perché stanno in `%APPDATA%`.

**Disinstallare.** Da `Impostazioni > App > App installate` (o da `Impostazioni` di RustTaskManager, `Disinstalla`). Dopo la conferma e il UAC il programma toglie la sostituzione di Gestione attività se puntava a lui, il collegamento, la voce di disinstallazione e l'avvio con Windows, poi cancella la cartella in `Program Files` (se non è possibile subito, al prossimo riavvio). Le impostazioni in `%APPDATA%\RustTaskManager` restano, come d'uso su Windows: cancellale a mano se non ti servono.

**Percorso rotto.** Se la sostituzione di Gestione attività punta a un `rtm.exe` che non esiste più (per esempio dopo aver cancellato la cartella a mano), `Impostazioni` mostra un avviso anche quando l'app non è installata. Con una copia installata il pulsante `Ripara` la reimposta su quella copia; senza, il pulsante `Ripristina Gestione attività` toglie la sostituzione e Ctrl+Shift+Esc torna ad aprire Gestione attività di Windows. La stessa scelta compare usando l'interruttore dal menu `⋯`.

**Sostituzione già presente.** Se scegli di sostituire Gestione attività durante l'installazione e un altro programma lo sostituisce già, prima del UAC compare la stessa domanda dell'interruttore: con `No` l'installazione prosegue senza sostituirlo. Se la sostituzione non riesce, il resto dell'installazione resta valido e un messaggio lo segnala; puoi riprovare dalle Impostazioni.

I manifest per winget sono in `packaging/winget/` (l'indirizzo di scarico è pubblico, quindi si possono pubblicare su `microsoft/winget-pkgs`; vedi `docs/release.md`).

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

Lo zip contiene `rtm.exe`, `README.md`, `LICENSE-MIT` e `LICENSE-APACHE` ed è creato con `tar.exe` (incluso in Windows 10 1803 e successivi). La versione predefinita è quella del workspace in `Cargo.toml`. Le release si creano su GitHub spingendo un tag `v*` (`.github/workflows/release.yml`): la CI compila x64 e ARM64, esegue i test su x64 e pubblica gli zip, gli eseguibili singoli e le impronte come release in questo repository, con il `GITHUB_TOKEN` integrato (una esecuzione manuale crea invece una bozza). Le note di release vengono da `CHANGELOG.md`. Procedura: `docs/release.md`.

## Privacy

- Nessuna telemetria: il programma non invia statistiche d'uso, rapporti di errore né identificatori.
- Due funzioni usano la rete (tramite WinHTTP, con le impostazioni proxy di Windows): `Verifica aggiornamenti`, accesa di serie e da spegnere se non la vuoi, e `Controlla su VirusTotal`, spenta finché non la attivi tu. Nient'altro apre connessioni di rete:
  - `Controlla su VirusTotal` invia a `www.virustotal.com` solo l'impronta SHA-256 del file (`GET /api/v3/files/<impronta>`), mai il file, con la tua chiave API personale. Serve salvare prima la chiave da `VirusTotal…` nel menu ⋯: viene conservata cifrata con DPAPI in `%APPDATA%\RustTaskManager\vt.key` (utilizzabile solo dallo stesso utente Windows sullo stesso computer) e si rimuove dalla stessa finestra. Le richieste sono al massimo 4 al minuto (limite della versione gratuita) e le risposte restano in memoria per 24 ore. `Apri il rapporto` apre la pagina di VirusTotal nel browser.
  - `Verifica aggiornamenti` (menu ⋯ o Impostazioni › Privacy e rete, accesa di serie): all'avvio e poi al massimo una volta al giorno (l'ora dell'ultimo controllo è in `settings.ini`) invia una sola richiesta `GET` a `api.github.com` (`/repos/Franz-89/RustTaskManager/releases/latest`) con l'intestazione `User-Agent: RustTaskManager/<versione>` e nessun altro dato: nessun identificatore, nessun cookie. Come in ogni richiesta, GitHub vede l'indirizzo IP. Il controllo periodico non scarica nulla da solo: solo quando fai clic per aggiornare scarica l'eseguibile da `github.com` (il download della release, reindirizzato al server file di GitHub) e nient'altro, e ne controlla l'impronta SHA-256 rispetto al digest pubblicato da GitHub prima di sostituire `rtm.exe` (previa conferma UAC). Se esiste una versione più recente, la copia installata mostra un avviso nella barra di stato, il pulsante `Installa la versione <versione>` in `Impostazioni` e un fumetto nell'area di notifica (una sola volta per versione); le copie portatili invece aprono la pagina della release nel browser. `Verifica ora` esegue lo stesso controllo una volta e ne mostra sempre l'esito; se non c'è ancora nessuna release pubblicata (risposta 404) dice `Informazioni sugli aggiornamenti non disponibili`, mentre il controllo giornaliero tace.
- Impostazioni e regole sono salvate in `%APPDATA%\RustTaskManager` (`settings.ini`, `rules.ini`, `startup-impact.ini`, e `vt.key` se hai salvato una chiave). I file di dump creati con `Crea file di dump` vanno in `%LOCALAPPDATA%\RustTaskManager\Dumps`.

## Licenza

MIT oppure Apache-2.0, a tua scelta (`LICENSE-MIT`, `LICENSE-APACHE`).

[Piano di lavoro](docs/plans/rust-task-manager-plan.md)
