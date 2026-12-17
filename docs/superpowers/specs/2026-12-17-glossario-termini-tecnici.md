# Glossario dei termini tecnici

Inventario dei termini tecnici mostrati nell'interfaccia che un utente medio potrebbe non capire, con la spiegazione breve proposta (tooltip). Le chiavi sono in `crates/rtm-ui/src/strings.rs` (enum `Key`). Le colonne dei processi sono definite in `view_model.rs:65-74` (macro `columns!`, la chiave coincide con il nome della colonna) e disegnate da `header_text` in `table.rs:1353`.

Colonne: Area | Tipo | Key | Etichetta attuale | Dove (file:riga) | Spiegazione proposta (max 160 caratteri)

## Processi (elenco e menu contestuale)

| Area | Tipo | Key | Etichetta | Dove | Spiegazione proposta |
|---|---|---|---|---|---|
| Processi | colonna | `Pid` | PID | view_model.rs:65; table.rs:1296 | Numero che Windows assegna a ogni programma in esecuzione. Serve a distinguere due processi con lo stesso nome. |
| Processi | colonna | `ParentPid` | Processo padre | view_model.rs:65; table.rs:1296 | Il programma che ha avviato questo processo. Se il padre viene chiuso, i processi avviati da lui possono restare attivi. |
| Processi | colonna | `Session` | Sessione | view_model.rs:66; table.rs:1298 | Numero della sessione utente a cui appartiene il processo. La sessione 0 è riservata ai servizi di Windows. |
| Processi | colonna | `Signature` | Firma | view_model.rs:67; table.rs:1306 | Se il programma ha una firma digitale valida, cioè garantisce chi lo ha creato e che non è stato alterato. |
| Processi | colonna | `CommandLine` | Riga di comando | view_model.rs:68 | Il comando completo usato per avviare il programma, comprese le opzioni. Utile per capire cosa sta facendo. |
| Processi | colonna | `Threads` | Thread | view_model.rs:68 | Quante attività parallele svolge il programma al suo interno. Più thread permettono di sfruttare più core della CPU. |
| Processi | colonna | `Handles` | Handle | view_model.rs:69 | Quanti oggetti di Windows (file, chiavi, finestre) il processo tiene aperti. Se cresce sempre può indicare un problema. |
| Processi | colonna | `WorkingSet` | Set di lavoro | view_model.rs:69; table.rs:1301 | La memoria RAM che il processo sta usando in questo momento. È il valore più vicino a quello che si intende per memoria usata. |
| Processi | colonna | `PeakWorkingSet` | Picco set di lavoro | view_model.rs:70; table.rs:1302 | Il massimo di RAM usata dal processo da quando è stato avviato. Mostra quanto ha richiesto nei momenti di maggior carico. |
| Processi | colonna | `IoRead` | Letture I/O | view_model.rs:70; table.rs:1303 | Quanti dati il processo legge da disco e rete ogni secondo. Valori alti e costanti possono rallentare il PC. |
| Processi | colonna | `IoWrite` | Scritture I/O | view_model.rs:71; table.rs:1304 | Quanti dati il processo scrive su disco e rete ogni secondo. Valori alti e costanti possono rallentare il PC. |
| Processi | colonna | `Io` | I/O | view_model.rs:63; table.rs:1366 | Ingresso/uscita: il traffico di dati verso disco e rete. Se è alto, i programmi possono diventare lenti. |
| Processi | colonna | `CpuTime` | Tempo CPU | view_model.rs:71; table.rs:1305 | Il tempo totale di calcolo che il processore ha dedicato al processo da quando è partito, non il tempo trascorso. |
| Processi | opzione (menu) | `CpuPercentPerCore` | CPU % per core (100% = un core logico) | menus.rs:94; palette.rs:277 | Mostra la CPU rispetto a un solo core: un programma che li usa tutti può superare 100%. Spenta, il totale è su 100%. |
| Processi | opzione (menu) | `Affinity` | Affinità… | menus.rs:320; actions_ui.rs:1064 | Sceglie su quali core della CPU può girare il programma. Serve di rado, per limitare quanta CPU può occupare. |
| Processi | opzione (menu) | `EfficiencyMode` | Modalità efficienza | menus.rs:328 | Riduce priorità e consumo del programma per lasciare risorse agli altri e risparmiare batteria. Può renderlo più lento. |
| Processi | opzione (menu) | `PriorityRealtime` | Tempo reale | menus.rs:306 | La priorità massima: il programma passa davanti a tutti. Se esagera, Windows può bloccarsi. Da evitare. |
| Processi | opzione (menu) | `Priority` | Priorità | menus.rs:315 | Quanto Windows favorisce il programma quando la CPU è occupata. Una priorità più alta lo rende più reattivo. |
| Processi | opzione (menu) | `CreateMemoryDump` | Crea file di dump | menus.rs:355; palette.rs:275 | Salva su file una copia della memoria del programma. Serve agli sviluppatori per cercare la causa di un errore. |
| Processi | opzione (menu) | `EndTree` | Termina albero dei processi | menus.rs:276; palette.rs:265 | Chiude il programma e anche tutti i processi che ha avviato. Può far perdere il lavoro non salvato. |
| Processi | opzione (menu) | `RuleRemember` | Ricorda per questo programma… | menus.rs:334 | Salva la priorità, l'affinità o la modalità efficienza scelte e le riapplica ogni volta che il programma si avvia. |
| Processi | opzione (menu) | `RulesMenu` | Regole… | menus.rs:116 | Elenco delle impostazioni salvate per i singoli programmi, che puoi consultare o rimuovere. |
| Processi | opzione (menu) | `RuleOnlyThisPath` | Solo per questo percorso | rules_ui.rs:119 | La regola vale solo per il programma in questa cartella, non per altri con lo stesso nome. |
| Processi | opzione (menu) | `CheckVirusTotal` | Controlla su VirusTotal | menus.rs:361 | Chiede a VirusTotal, servizio online con molti antivirus, se il programma è sospetto. Viene inviata solo la sua impronta, non il file. |
| Processi | opzione (menu) | `VirusTotalMenu` | VirusTotal… | menus.rs:118 | Qui inserisci la tua chiave gratuita per usare VirusTotal. La funzione è facoltativa e spenta finché non la attivi. |
| Processi | opzione (menu) | `RecordInBackground` | Registra cronologia in background | menus.rs:108; palette.rs:248 | Continua a memorizzare l'uso delle risorse anche con la finestra chiusa o ridotta, così la Diagnosi ha dati su cui lavorare. |
| Processi | opzione (menu) | `ReplaceTaskManager` | Sostituisci Gestione attività di Windows | menus.rs:173; ifeo.rs:668 | Fa aprire questo programma al posto di Gestione attività con Ctrl+Maiusc+Esc. Si può annullare disattivando l'opzione. |
| Processi | opzione (menu) | `StartWithWindows` | Avvia con Windows (nell'area di notifica) | menus.rs:99 | Avvia il programma all'accensione del PC, ridotto a icona accanto all'orologio, così la cronologia parte subito. |
| Processi | opzione (menu) | `MinimizeToTray` | Riduci a icona nell'area di notifica | menus.rs:85; palette.rs:256 | Quando riduci la finestra, il programma resta accanto all'orologio invece che nella barra delle applicazioni. |
| Processi | etichetta | `Suspended` | Sospeso | table.rs:1268; view_model.rs:799 | Il processo è congelato: esiste ancora ma non esegue nulla, finché non lo riprendi. |
| Processi | etichetta | `HandlesFind` | Trova handle | views/diagnosis.rs:454 | Cerca quali programmi tengono aperto un file o una cartella. Utile quando Windows dice che un file è in uso. |
| Processi | etichetta | `HandlesCloseAction` | Chiudi handle | strings.rs:360 | Forza la chiusura del collegamento di un programma con un file. Può far bloccare il programma o perdere dati. |
| Processi | etichetta | `PaletteFindPort` | Trova proprietario porta | palette.rs:304 | Mostra quale programma sta usando una certa porta di rete, cioè un "ingresso" numerato per la comunicazione. |

## Dettagli del processo (pannello laterale)

| Area | Tipo | Key | Etichetta | Dove | Spiegazione proposta |
|---|---|---|---|---|---|
| Dettagli | etichetta | `FieldImage` | Percorso immagine | details_model.rs:201 | La posizione sul disco del file eseguibile (.exe) da cui è partito il programma. |
| Dettagli | etichetta | `FieldWorkingDirectory` | Cartella di lavoro | details_model.rs:204 | La cartella in cui il programma legge e salva i file se non gli viene indicato altro. |
| Dettagli | etichetta | `FieldSignature` | Firma | details_model.rs:217 | Se il programma ha una firma digitale valida, che garantisce chi lo ha creato e che non è stato modificato. |
| Dettagli | etichetta | `FieldSha256` | SHA-256 | details_model.rs:227 | Impronta digitale del file: una sequenza che cambia se il file cambia. Serve a riconoscerlo con certezza. |
| Dettagli | etichetta | `FieldVirusTotal` | VirusTotal | details_model.rs:270 | Risultato del controllo su VirusTotal: quanti antivirus segnalano il file come sospetto. |
| Dettagli | etichetta | `FieldParent` | Processo padre | details_model.rs:262 | Il programma che ha avviato questo processo. |
| Dettagli | scheda | `PaneModules` | Moduli | details_pane.rs:53 | Le librerie (file .dll) e i file di codice che il programma ha caricato. Utile per capire cosa usa. |
| Dettagli | colonna | `ModBase` | Indirizzo di base | details_model.rs:528 | La posizione in memoria dove è stato caricato il modulo. Interessa quasi solo a chi sviluppa software. |
| Dettagli | scheda | `PaneNetwork` | Rete | details_pane.rs:52 | Le connessioni di rete aperte dal processo e quanti dati ha inviato e ricevuto. |
| Dettagli | colonna | `NetProtocol` | Protocollo | details_model.rs:458 | Il tipo di comunicazione usato (TCP o UDP). TCP è più affidabile, UDP è più veloce. |
| Dettagli | colonna | `NetLocalPort` | Porta locale | details_model.rs:460 | Numero che identifica il "canale" aperto su questo PC per la connessione. |
| Dettagli | colonna | `NetRemoteAddress` | Indirizzo remoto | details_model.rs:461 | L'indirizzo del computer o del server con cui il programma sta comunicando. |
| Dettagli | colonna | `NetState` | Stato | details_model.rs:463 | La fase della connessione (ad esempio in ascolto, stabilita, in chiusura). |
| Dettagli | stato | `TcpListen` | In ascolto | details_model.rs:378 | Il programma aspetta che altri computer si colleghino a lui. |
| Dettagli | stato | `TcpEstablished` | Stabilita | details_model.rs:381 | La connessione è attiva e i dati possono passare nelle due direzioni. |
| Dettagli | stato | `TcpCloseWait` | Attesa chiusura | details_model.rs:384 | L'altro computer ha chiuso la connessione e il programma non l'ha ancora chiusa. Se dura a lungo, può essere un difetto. |
| Dettagli | stato | `TcpTimeWait` | Attesa temporizzata | details_model.rs:387 | La connessione è chiusa ma Windows la tiene un attimo per sicurezza. È normale e passa da sola. |
| Dettagli | etichetta | `SecTemp` | Eseguito da una cartella temporanea | details_model.rs:52 | I programmi legittimi di rado partono da qui: è un percorso usato spesso da malware o installatori. Verifica che lo conosca. |
| Dettagli | etichetta | `SecAppData` | Eseguito da AppData | details_model.rs:53 | AppData contiene i dati dei programmi dell'utente. Alcuni programmi vi partono, ma anche malware: verifica che lo conosca. |

## Prestazioni

| Area | Tipo | Key | Etichetta | Dove | Spiegazione proposta |
|---|---|---|---|---|---|
| Prestazioni / CPU | etichetta | `Utilization` | Utilizzo | performance.rs:277 | Quanta parte della potenza del processore è in uso in questo momento. |
| Prestazioni / CPU | etichetta | `Speed` | Velocità | performance.rs:279 | La frequenza attuale del processore. Cambia da sola: sale quando serve potenza, scende per risparmiare energia. |
| Prestazioni / CPU | etichetta | `MaxSpeed` | Velocità di base | performance.rs:280 | La frequenza di riferimento del processore, indicata dal produttore. Con carico può salire oltre. |
| Prestazioni / CPU | etichetta | `LogicalProcessors` | Processori logici | performance.rs:220 | I "cervelli" che Windows vede: ogni core fisico può contare per due grazie all'hyper-threading. |
| Prestazioni / CPU | etichetta | `KernelTime` | Tempo kernel | performance.rs:278 | La parte di CPU usata da Windows stesso, non dai programmi. Se è alta, di solito dipende da driver o dischi. |
| Prestazioni / CPU | etichetta | `Threads` | Thread | performance.rs:298 | Il numero totale di attività parallele in esecuzione su tutto il sistema. |
| Prestazioni / CPU | etichetta | `Handles` | Handle | performance.rs:299 | Il numero totale di oggetti di Windows (file, chiavi, finestre) tenuti aperti da tutti i programmi. |
| Prestazioni / Memoria | etichetta | `PagingFile` | File di paging | performance.rs:1102 | File su disco che Windows usa come memoria extra quando la RAM non basta. È molto più lento della RAM. |
| Prestazioni / Memoria | etichetta | `Committed` | Impegnata | performance.rs:331 | La memoria che Windows ha promesso ai programmi (RAM più file di paging) rispetto al massimo possibile. |
| Prestazioni / Memoria | etichetta | `Standby` | Standby (cache) | performance.rs:332 | Memoria con dati già usati, tenuta pronta per riaprire in fretta i programmi. Windows la libera quando serve. |
| Prestazioni / Memoria | etichetta | `Modified` | Modificata | performance.rs:349 | Memoria con dati cambiati che Windows deve ancora salvare su disco prima di poterla riutilizzare. |
| Prestazioni / Memoria | etichetta | `PagedPool` | Pool di paging | performance.rs:350 | Memoria usata dal nucleo di Windows e dai driver, che può essere spostata su disco. Se cresce senza fermarsi, è un guasto. |
| Prestazioni / Memoria | etichetta | `NonPagedPool` | Pool non di paging | performance.rs:351 | Memoria di Windows e dei driver che deve restare sempre in RAM. Una crescita continua indica un driver difettoso. |
| Prestazioni / Memoria | etichetta | `Compressed` | Compressa | performance.rs:352 | Dati poco usati che Windows comprime per risparmiare RAM, senza scriverli su disco. |
| Prestazioni / Disco | etichetta | `ActiveTime` | Tempo attivo | performance.rs:376 | La percentuale di tempo in cui il disco è occupato. Vicino al 100% il PC risulta lento. |
| Prestazioni / Disco | etichetta | `TransferRate` | Velocità trasferimento | strings.rs:42 | Quanti dati al secondo il disco legge e scrive in questo momento. |
| Prestazioni / Rete | etichetta | `LinkSpeed` | Velocità collegamento | performance.rs:407 | La velocità massima della connessione tra il PC e la rete, non quella reale di internet. |
| Prestazioni / Rete | etichetta | `Throughput` | Velocità effettiva | performance.rs:1300 | Quanti dati passano davvero in questo momento sulla rete, tra invio e ricezione. |
| Prestazioni / GPU | etichetta | `DedicatedMemory` | Memoria GPU dedicata | performance.rs:449 | Memoria della scheda video riservata solo a lei. Grafica e giochi pesanti la riempiono. |
| Prestazioni / GPU | etichetta | `SharedMemory` | Memoria GPU condivisa | performance.rs:450 | Parte della RAM di sistema che la scheda video può prendere in prestito. È più lenta di quella dedicata. |
| Prestazioni / GPU | etichetta | `Engines` | Motori | performance.rs:1415 | Le parti della scheda video che svolgono compiti diversi: grafica 3D, video, copia dati e altro. |
| Prestazioni | opzione | `AboutPrivateMemory` | Memoria privata | integration/about.rs:61 | La memoria riservata al solo programma, che non condivide con altri. Indica quanto pesa davvero. |

## Diagnosi

| Area | Tipo | Key | Etichetta | Dove | Spiegazione proposta |
|---|---|---|---|---|---|
| Diagnosi | titolo | `DiagTimeline` | Cronologia | views/diagnosis.rs:1177 | Grafico dell'uso di CPU, memoria, disco, rete e GPU negli ultimi minuti. Scorri il cursore per vedere un momento preciso. |
| Diagnosi | titolo | `DiagFindings` | Problemi rilevati | views/diagnosis.rs:1356 | Anomalie trovate analizzando la cronologia, con un consiglio su cosa fare. |
| Diagnosi | etichetta | `DiagLive` | In tempo reale | views/diagnosis.rs:1197 | Il cursore segue i dati più recenti. Spostalo indietro per guardare cosa è successo prima. |
| Diagnosi | etichetta | `DiagGap` | Nessun campione (in pausa o nascosto) | strings.rs:143 | In questo intervallo non sono stati raccolti dati, ad esempio perché l'app era in pausa o nascosta. |
| Diagnosi | etichetta | `DiagWhoBar` | Chi usa… | views/diagnosis.rs:448 | Trascina un file o inserisci una porta di rete per scoprire quali programmi li stanno usando. |
| Diagnosi | etichetta | `WhoPort` | Porta | views/diagnosis.rs:449 | Numero che identifica un "ingresso" di rete su questo PC. Inseriscilo per vedere quale programma lo usa. |
| Diagnosi | titolo | `FindingCommitTitle` | La memoria impegnata è al {percent} del limite | diagnosis_text.rs:136 | La memoria promessa ai programmi sta per esaurire il limite di RAM più file di paging. Oltre, i programmi falliscono. |
| Diagnosi | titolo | `FindingPagingTitle` | Windows sta rileggendo la memoria dal disco | diagnosis_text.rs:152 | La RAM è insufficiente e Windows sposta dati su disco e li ricarica. Il PC rallenta molto. |
| Diagnosi | titolo | `FindingPagefileTitle` | Il file di paging è quasi pieno… | diagnosis_text.rs:164 | Il file su disco usato come memoria extra è quasi pieno: i programmi possono bloccarsi o essere chiusi. |
| Diagnosi | titolo | `FindingHandleGrowthTitle` | {name} continua ad aprire altri handle | diagnosis_text.rs:124 | Il programma apre sempre più collegamenti a file e risorse senza chiuderli: è un difetto detto perdita di handle. |
| Diagnosi | titolo | `FindingMemoryGrowthTitle` | {name} continua a usare più memoria | diagnosis_text.rs:113 | La memoria del programma cresce nel tempo senza fermarsi, di solito per una perdita di memoria (memory leak). |

## Avvio

| Area | Tipo | Key | Etichetta | Dove | Spiegazione proposta |
|---|---|---|---|---|---|
| Avvio | colonna | `StartupImpact` | Impatto all'avvio | views/startup.rs:65 | Quanto il programma rallenta l'accensione del PC, in base a CPU e disco usati nei primi minuti. |
| Avvio | colonna | `StartupSource` | Origine | views/startup.rs:66 | Dove Windows trova l'istruzione di avviare il programma: registro, cartella Esecuzione automatica, attività pianificata e così via. |
| Avvio | colonna | `Publisher` | Autore | views/startup.rs:63 | Chi ha creato il programma, secondo le informazioni del file. Può mancare. |
| Avvio | valore | `StartupSourceRegistryUser` | Registro (utente) | views/startup.rs:166 | Voce nel registro di Windows, l'archivio delle impostazioni, valida solo per il tuo utente. |
| Avvio | valore | `StartupSourceFolder` | Cartella Esecuzione automatica | views/startup.rs:174 | Cartella speciale: i programmi o collegamenti inseriti qui partono all'accesso a Windows. |
| Avvio | valore | `StartupSourceStoreApp` | App dello Store | views/startup.rs:175 | App installata dal Microsoft Store che chiede di avviarsi insieme a Windows. |
| Avvio | valore | `StartupSourceTask` | Attività pianificata | views/startup.rs:176 | Operazione che Windows esegue in automatico in un momento stabilito, ad esempio all'accesso. |
| Avvio | valore | `StartupSourceService` | Servizio | views/startup.rs:177 | Programma di sfondo gestito da Windows, senza finestra. Si modifica dalla scheda Servizi. |
| Avvio | valore | `StartupDisabledByPolicy` | Disabilitato dai criteri | views/startup.rs:185 | Un'impostazione di sistema, spesso decisa dall'amministratore, impedisce l'avvio. Non si cambia da qui. |
| Avvio | valore | `StartupImpactNotMeasured` | Non misurato | strings.rs:187 | L'impatto si misura solo quando il programma parte davvero con Windows, quindi non è ancora disponibile. |
| Avvio | etichetta | `StartupNeedsAdmin` | Sono necessari diritti di amministratore | strings.rs:201 | Per modificare questa voce serve riavviare l'app come amministratore. |

## Servizi

| Area | Tipo | Key | Etichetta | Dove | Spiegazione proposta |
|---|---|---|---|---|---|
| Servizi | colonna | `Pid` | PID | services_model.rs:43 | Numero del processo che esegue il servizio. Vuoto se il servizio è fermo. |
| Servizi | colonna | `SvcStartupType` | Tipo di avvio | services_model.rs:45 | Quando parte il servizio: sempre all'accensione, solo su richiesta oppure mai. |
| Servizi | colonna | `SvcHostProcess` | Processo host | services_model.rs:46 | Il processo (spesso svchost.exe) che ospita il servizio. Più servizi possono condividerlo. |
| Servizi | colonna | `SvcAccount` | Account | services_model.rs:48 | L'account Windows con cui gira il servizio. Ne determina i permessi su file e sistema. |
| Servizi | valore | `SvcStartAutomaticDelayed` | Automatico (avvio ritardato) | services_model.rs:95 | Parte da solo, ma qualche minuto dopo l'accensione, per non rallentare l'avvio. |
| Servizi | valore | `SvcStartAutomaticTrigger` | Automatico (trigger) | services_model.rs:96 | Parte da solo quando succede un evento, ad esempio si collega un dispositivo o arriva la rete. |
| Servizi | valore | `SvcStartManualTrigger` | Manuale (trigger) | services_model.rs:98 | Non parte da solo all'accensione, ma Windows lo avvia quando succede un evento specifico. |
| Servizi | valore | `SvcStartBoot` | Avvio | services_model.rs:93 | Servizio del sistema che parte prima di tutto, insieme al driver del disco. Non va modificato. |
| Servizi | valore | `SvcStartSystem` | Sistema | services_model.rs:94 | Servizio di sistema caricato all'accensione, dopo quelli di Avvio. Non va modificato. |
| Servizi | etichetta | `SvcDependsOn` | Dipende da | services_model.rs:470 | I servizi che devono funzionare prima di questo. Se li fermi, anche questo si ferma. |
| Servizi | etichetta | `SvcRequiredBy` | Richiesto da | services_model.rs:472 | I servizi che hanno bisogno di questo per funzionare. Fermarlo li ferma tutti. |
| Servizi | opzione | `SvcNonMicrosoft` | Solo non Microsoft | views/services.rs:212 | Nasconde i servizi di Windows e mostra solo quelli installati da altri programmi: i più sicuri da esaminare. |
