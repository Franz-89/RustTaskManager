# RustTaskManager — piano di lavoro

Un task manager per Windows 10/11 scritto in Rust: veloce quanto quello di sistema, utile quanto Process Explorer, semplice da usare e reattivo anche quando il PC è sotto sforzo.

## Obiettivi e decisioni

- Obiettivi misurabili (verificati dal benchmark della fase 0):
  - finestra visibile entro 100 ms dal tasto, a freddo;
  - meno di 15 MB di RAM privata;
  - meno dello 0,5% di CPU con aggiornamento ogni secondo e circa 300 processi;
  - eseguibile unico sotto i 3 MB, senza runtime da installare;
  - interfaccia reattiva anche con un processo che satura la CPU.
- Linguaggio e librerie:
  - Rust stabile, target `x86_64-pc-windows-msvc` (ARM64 in fase 6);
  - crate `windows-sys` per le chiamate Win32 e native semplici; crate `windows` solo dove serve COM (DirectWrite, UI Automation);
  - niente runtime async (tokio), niente framework UI: thread di sistema e canali;
  - dipendenze ridotte al minimo e giustificate una per una.
- Struttura del workspace Cargo:
  - `rtm-core`: raccolta dati, nessuna interfaccia, testabile da solo;
  - `rtm-ui`: finestra, rendering e interazione;
  - `rtm`: l'eseguibile, che unisce i due e offre anche la riga di comando.
- Interfaccia disegnata in proprio con un rasterizzatore software (bitmap GDI + testo DirectWrite), tabella virtualizzata (si disegnano solo le righe visibili). Niente WinUI/XAML né Electron. Direct2D/Direct3D sono stati scartati dopo la misura: il driver della scheda video costava 30-40 MB di memoria privata (47 MB contro 15 MB), e senza driver l'interfaccia funziona anche se la GPU si blocca.
- Raccolta dati: una sola `NtQuerySystemInformation(SystemProcessInformation)` per tutti i processi; i dati costosi si calcolano una volta e si tengono in cache; le fonti pesanti (ETW) si accendono solo quando la vista che le mostra è aperta.
- Nessun driver kernel: più sicuro, nessun conflitto con antivirus e anti-cheat. Di conseguenza niente temperatura della CPU.
- Esclusi di proposito: "pulitori" di RAM, scheda Cronologia app, scheda Utenti separata, stima dell'impatto all'avvio (sostituita da una misura).
- Il programma parte senza privilegi (`asInvoker`) e offre "Riavvia come amministratore" quando serve.

## Fase 0 — Fondamenta

### 0.1 Repository e toolchain

- [x] Creare il workspace Cargo con i crate `rtm-core`, `rtm-ui` e `rtm`
- [x] Fissare la toolchain in `rust-toolchain.toml` (stabile, target MSVC)
- [x] Profilo release snello: `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`
- [x] Manifest dell'applicazione: DPI PerMonitorV2, `asInvoker`, Common Controls v6, codepage UTF-8
- [x] Aggiungere `.gitignore`, `README.md` e licenza
- [x] CI su GitHub Actions: `cargo fmt --check`, `clippy -D warnings`, test, build release con dimensione dell'eseguibile nel riepilogo

### 0.2 Banco di misura

- [x] Comando `cargo xtask bench` che misura il tempo fino al primo frame (dall'avvio del processo alla prima finestra visibile; il primo `Present` non è osservabile dall'esterno senza strumentare il programma)
- [x] Misurare RAM privata e CPU media su 60 secondi di funzionamento
- [x] Registrare gli stessi valori per `taskmgr.exe` come riferimento in `docs/bench.md` (misura del 2026-12-16: 42 ms, 40,7 MB privati, 0,25% CPU media; la prima misura della fase 0 dava 0,57%)

## Fase 1 — Motore di raccolta dati (`rtm-core`)

### 1.1 Istantanea dei processi

- [x] Wrapper di `NtQuerySystemInformation(SystemProcessInformation)` con buffer riutilizzato che cresce su `STATUS_INFO_LENGTH_MISMATCH`
- [x] Convertire ogni voce in una struttura compatta: PID, PID padre, ora di creazione, nome, tempi CPU, working set, memoria privata, handle, thread, contatori I/O, sessione
- [x] Identità del processo come coppia (PID, ora di creazione), per non confondere i PID riutilizzati
- [x] Calcolo delle differenze tra due istantanee: CPU %, I/O al secondo, processi nati e terminati
- [x] Opzione CPU % normalizzata sul totale dei core (come Windows) o per singolo core
- [x] Test unitari con buffer sintetici

### 1.2 Contatori di sistema

- [x] CPU totale e per core (`SystemProcessorPerformanceInformation`) e frequenza attuale
- [x] Memoria: in uso, commit e limite, memoria compressa, cache; standby e modificata se disponibili senza privilegi
- [x] Rete totale per interfaccia con `GetIfTable2`
- [x] Disco totale per unità con `IOCTL_DISK_PERFORMANCE` (circa 10 µs a campione, niente PDH)
- [x] GPU per scheda e per motore con `D3DKMTQueryStatistics`, memoria video e temperatura dove il driver la espone, letti su un thread separato (nessun ripiego PDH per ora)

### 1.3 Dettagli calcolati una volta, con cache

- [x] Thread di lavoro a bassa priorità per i dati costosi, mai sul thread dell'interfaccia
- [x] Percorso completo (`QueryFullProcessImageNameW` con `PROCESS_QUERY_LIMITED_INFORMATION`) e riga di comando (`ProcessCommandLineInformation`)
- [x] Descrizione, produttore e versione dalle risorse dell'eseguibile
- [x] Icona dell'eseguibile, convertita una volta in bitmap Direct2D
- [x] Firma digitale con `WinVerifyTrust`, in coda a priorità minima
- [x] Identità del pacchetto per le app dello Store
- [x] Cache per identità del processo e per percorso dell'eseguibile, ripulita quando il processo termina

### 1.4 Finestre e stato "Non risponde"

- [x] Associare finestre e processi con `EnumWindows` su un thread di lavoro
- [x] Rilevare le finestre bloccate con `IsHungAppWindow`, senza mai inviare messaggi sincroni ad altri processi
- [x] Raggruppare i processi in "app" (finestra principale, albero dei processi, pacchetto)

### 1.5 Campionatore

- [x] Thread di campionamento con intervallo configurabile (0,5 / 1 / 2 / 5 secondi, pausa)
- [x] Con finestra nascosta o ridotta a icona: solo i contatori di sistema, a frequenza bassa
- [x] Pubblicare ogni istantanea come dato immutabile condiviso (`Arc`), così l'interfaccia non aspetta mai il campionatore
- [x] Secondo campione rapido dopo 250 ms all'avvio, per avere subito la CPU %
- [x] Misurare il costo del campionamento (`cargo run -p rtm-core --release --example sample_cost`): contatori di sistema 0,1 ms; lista processi 3,2 ms con 430 processi, di cui 3,15 ms nella chiamata di Windows stessa (limite del kernel); circa 0,03% della CPU con aggiornamento al secondo

### Limiti noti della fase 1

- Su macchine con più di 64 processori logici (più gruppi) la CPU di sistema copre solo il gruppo del thread di campionamento.
- Le firme verificate tramite catalogo usano SHA-256: i file firmati solo con cataloghi SHA-1 risultano non firmati.
- Un PID riutilizzato nell'istante tra la lettura dei processi e quella delle finestre può assegnare per un giro la finestra sbagliata.
- Un eseguibile sostituito tra il calcolo dei dati del file e quello della firma può mostrare la firma del nuovo file.
- I valori della GPU arrivano con un giro di ritardo; una nuova scheda di rete compare entro 30 secondi.
- I file su unità di rete non vengono letti (niente icona, descrizione né firma), per non bloccare il calcolo dei dettagli.

## Fase 2 — Interfaccia e prima versione utilizzabile (`rtm-ui`)

### 2.1 Finestra e rendering

- [x] Finestra Win32 con ciclo dei messaggi e disegno software su bitmap GDI (Direct2D scartato dopo la misura della memoria)
- [x] Cache dei layout di testo DirectWrite
- [x] Tema chiaro/scuro che segue quello di Windows, barra del titolo scura con `DwmSetWindowAttribute`
- [ ] DPI per monitor e cambio di monitor senza sfocature (implementato, da provare con due monitor a DPI diversi)
- [x] Thread dell'interfaccia a priorità superiore alla normale
- [x] Primo frame disegnato appena arriva la prima istantanea

### 2.2 Tabella dei processi

- [x] Tabella virtualizzata: colonne ridimensionabili, riordinabili e selezionabili, ordinamento
- [x] Tre modalità: raggruppata per app, ad albero, piatta
- [x] Colorazione dei valori alti, come nel task manager di sistema
- [x] Navigazione completa da tastiera e selezione multipla
- [x] Provider UI Automation, così i lettori di schermo leggono la tabella disegnata in proprio

### 2.3 Ricerca e comandi

- [x] Digitare in qualsiasi punto filtra per nome, PID, percorso, riga di comando e titolo della finestra
- [x] Palette dei comandi con Ctrl+K (per esempio `kill chrome`, `porta 8080`)

### 2.4 Azioni sui processi

- [x] Chiusura gentile (`WM_CLOSE`) e terminazione forzata
- [x] Chiudere un processo con tutto il suo albero e tutte le istanze di un programma
- [ ] Chiudere la finestra indicata con un mirino (implementato, da provare dal vivo)
- [x] Sospendere e riprendere un processo
- [x] Riavviare un processo con la stessa riga di comando e la stessa cartella
- [x] Priorità, affinità e modalità efficienza
- [x] Apri percorso, proprietà del file, copia della riga di comando
- [x] Dump di memoria con `MiniDumpWriteDump`
- [x] Avviso prima di chiudere processi critici per il sistema
- [x] "Riavvia come amministratore" che conserva ordinamento e colonne (impostazioni) e selezione (`--select`); il filtro di ricerca non viene conservato

### 2.5 Prestazioni

- [x] Grafici di CPU (totale e per core), memoria (barra della composizione), disco, rete e GPU
- [x] Buffer circolare degli ultimi minuti alimentato dal campionatore

### 2.6 Integrazione con Windows

- [x] Istanza unica: una seconda apertura porta in primo piano la finestra esistente
- [x] Opzione per sostituire il task manager su Ctrl+Shift+Esc tramite la chiave IFEO di `taskmgr.exe`, reversibile dalle impostazioni (provata dal vivo il 17/12/2026 con la copia installata in Programmi)
- [x] Icona nell'area di notifica con mini-grafico della CPU
- [x] Modalità compatta sempre in primo piano
- [ ] "Esegui nuova attività" e "Riavvia Esplora risorse" (implementati, da provare dal vivo)
- [x] Impostazioni salvate in un file INI in `%APPDATA%\RustTaskManager`, con un lettore scritto in proprio

### 2.7 Verifica della prima versione

- [x] Banco di misura: tutti gli obiettivi rispettati (finestra 30 ms, 13,2 MiB privati, 0,18% CPU, eseguibile 2 MB), confronto con `taskmgr.exe` aggiornato in `docs/bench.md`
- [x] Prova sotto carico con `cargo xtask stress`: tutti i core saturi e RAM all'89%, nessun blocco, latenza della finestra p99 ≤ 4,3 ms
- [ ] Prova su Windows 10 e Windows 11, con monitor a DPI diversi

## Fase 3 — Diagnosi

### 3.1 Cronologia

- [x] Buffer circolare degli ultimi 60 minuti a 1 secondo, entro 4 MB: contatori di sistema completi, per i processi solo i primi 20 di ogni metrica a ogni campione, valori quantizzati
- [x] Linea del tempo: si scorre indietro e, cliccando su un picco, si vede quali processi l'hanno causato
- [x] Registrazione in background ogni 5 secondi a finestra nascosta, solo se l'utente la attiva (opzione nel menu ⋯)

### 3.2 Pannello "Perché è lento?"

- [x] Rilevatore di CPU bloccata al 100% su un core per più di 30 secondi
- [x] Rilevatore di perdite di memoria (crescita costante della memoria privata in 10 minuti)
- [x] Rilevatore di commit vicino al limite e di uso intenso del file di paging
- [x] Rilevatore di disco saturo e di GPU satura
- [x] Rilevatore di handle in crescita continua e di finestre bloccate
- [x] Spiegazione in linguaggio semplice e azione suggerita per ogni problema
- [x] Test dei rilevatori con serie di dati sintetiche

### 3.3 Chi usa un file o una porta

- [ ] "Chi usa questo file?" con la Restart Manager API, trascinando il file sulla finestra o con "Sfoglia…" (implementato e provato con un file aperto dai test; trascinamento da provare dal vivo)
- [x] "Chi usa questa porta?" con `GetExtendedTcpTable` e `GetExtendedUdpTable`

## Fase 4 — Gestione del sistema

### 4.1 Avvio automatico completo

- [x] Leggere chiavi Run/RunOnce (utente e macchina, anche 32 bit), cartelle Esecuzione automatica e app dello Store
- [x] Leggere le attività pianificate all'accesso e all'avvio tramite il Task Scheduler (COM)
- [x] Leggere i servizi ad avvio automatico non Microsoft (filtro per produttore del file, non per firma)
- [x] Abilitare e disabilitare senza cancellare, con lo stesso meccanismo `StartupApproved` del task manager di sistema (provato dal vivo su voci di prova in HKCU; app dello Store e attività pianificate non provate dal vivo)
- [x] Impatto misurato: CPU e disco usati da ogni voce nei primi 60 secondi dopo l'accesso, con "Avvia con Windows" nell'area di notifica (provato con un accesso simulato, non con un accesso reale)

### 4.2 Servizi

- [x] Elenco con processo ospitante, stato, tipo di avvio e dipendenze
- [ ] Avvio, arresto, riavvio e cambio del tipo di avvio (implementati; provato solo il rifiuto senza privilegi, da provare dal vivo come amministratore)
- [x] Filtro "solo non Microsoft"

### 4.3 Regole persistenti

- [x] Regole per eseguibile: priorità, affinità, modalità efficienza
- [x] Applicazione automatica quando il processo compare (provata dal vivo su `ping`)

### 4.4 Utenti e sessioni

- [x] Colonna e filtro per utente e sessione
- [ ] Disconnessione e uscita dell'utente tramite le API WTS (implementate, non provate per non chiudere la sessione)

## Fase 5 — Strumenti avanzati

### 5.1 Rete per processo

- [x] Elenco delle connessioni di ogni processo (IP remoti, porte, stato), nel pannello dei dettagli
- [x] Traffico per processo via ETW (`Microsoft-Windows-Kernel-Network`), acceso solo con la colonna o la scheda visibile; senza privilegi solo l'elenco delle connessioni

### 5.2 Disco per processo

- [x] Letture e scritture per processo via ETW (`Microsoft-Windows-Kernel-File`, include la cache) con la colonna visibile; senza privilegi, ripiego sui contatori I/O

### 5.3 DLL e handle

- [x] Elenco dei moduli caricati da ogni processo
- [x] Ricerca di handle in tutti i processi (`SystemExtendedHandleInformation`), su un thread di lavoro con timeout contro i blocchi sulle named pipe, con chiusura dell'handle

### 5.4 Sicurezza

- [x] Segnalare processi senza firma o avviati da percorsi insoliti (`%TEMP%`, `%APPDATA%`, Download), colonna Sicurezza
- [ ] Controllo dell'hash su VirusTotal, disattivato di serie, con chiave API dell'utente protetta da DPAPI (implementato; mai provato contro VirusTotal perché manca una chiave)

### 5.5 Riga di comando ed esportazione

- [x] Comandi `rtm list --sort cpu --top 10`, `rtm kill <nome|pid> [--tree]`, `rtm who-uses <file>`, `rtm port <numero>`
- [x] Uscita in testo e in JSON
- [x] Esportare un'istantanea dall'interfaccia (Ctrl+S), da allegare alle richieste di assistenza

## Fase 6 — Distribuzione

- [x] Build ARM64 (compilazione incrociata sulla CI, verde; non provata su un dispositivo ARM64)
- Firma del codice rinviata per decisione del proprietario (2026-12-16): nessuna firma per ora, il passo nel flusso di rilascio resta disattivato; al primo avvio SmartScreen mostra un avviso
- [x] Le release si pubblicano nel repository sorgente `Franz-89/RustTaskManager`, reso pubblico il 2026-12-17, con il `GITHUB_TOKEN` integrato (il repository separato delle release non serve più): flusso di rilascio, controllo degli aggiornamenti e manifest winget puntano lì
- Nessun token da creare: `RELEASES_TOKEN` non serve più, il flusso usa il `GITHUB_TOKEN` con `contents: write` solo nel job di pubblicazione
- [ ] Prima release: `CHANGELOG.md`, versione in `Cargo.toml`, tag `vX.Y.Z`
- [x] Pacchetto portabile `.zip` (`cargo xtask package`, flusso di rilascio sui tag `v*`) e modelli di manifest per winget; l'invio a winget richiede un repository pubblico
- [x] Controllo degli aggiornamenti, solo se l'utente lo attiva (una volta al giorno sull'API delle release di GitHub; finché non esiste una release risponde 404)
- [x] README con funzioni, requisiti e informativa sulla privacy

## Fase 7 — Aspetto ispirato al Liquid Glass

- Richiesta del proprietario: rinnovare l'aspetto ispirandosi al Liquid Glass di Apple, con il lavoro affidato a GPT 6.3 Astra (Codex) dopo la chiusura di verifiche e integrazione.
- Vincoli: stessi limiti di memoria, CPU e tempo per frame delle fasi precedenti; nessuna libreria nuova; il rasterizzatore resta software; il vetro si disegna tutto dentro la finestra, senza Mica/Acrylic (non verificabili su questo PC con Windows 10).
- Esecuzione: Astra (Codex) si è fermato a metà per la quota; poi Fable 5.2 ha rivisto, deciso e coordinato, e agenti Sonnet hanno scritto il codice (per decisione del proprietario).
- Dettagli del sistema visivo in `docs/ui-design.md`, sezione "Visual system: glass".

- [x] Brief di design: materiali (vetro traslucido con sfocatura dei contenuti sottostanti, riflessi sui bordi), barre flottanti a capsula, angoli concentrici, ombre morbide, animazioni brevi della selezione; tema chiaro e scuro; contrasto e accessibilità
- [x] Primitive grafiche nel rasterizzatore: rettangoli arrotondati con antialiasing, sfocatura a box di una regione, gradienti, ombre
- [x] Applicazione a schede, barra di ricerca, tabelle, grafici, pannello dei dettagli, finestre di dialogo disegnate, barra di stato
- [x] Verifica: screenshot chiaro/scuro a 150% DPI e alla finestra minima, banco di misura (8,9 MiB privati, 0,15% CPU, finestra in 27 ms) e tempo per frame (mediana 2,3–2,7 ms a 1100×720, 3,3–3,9 ms a 1650×1080) entro i limiti
- Non provati dal vivo, solo letti nel codice: 100% DPI, animazioni ridotte e contrasto elevato (richiedono di cambiare le impostazioni di Windows)

## Rischi da tenere d'occhio

- Alcuni anti-cheat possono reagire all'apertura di handle verso i loro processi: niente iniezioni, accesso minimo, nessun handle verso processi protetti.
- ETW richiede i privilegi di amministratore: ogni funzione che lo usa deve avere un ripiego senza privilegi.
- La sostituzione tramite IFEO tocca il registro di sistema: va proposta, mai imposta, e deve essere annullabile.
- Le API non documentate (`Nt*`) possono cambiare tra versioni di Windows: isolarle in un modulo e coprirle con test.
