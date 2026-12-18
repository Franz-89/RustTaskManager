use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

mod de;
mod es;
mod fr;
mod ja;
mod ko;
mod pt_br;
mod ru;
mod zh_hans;

macro_rules! strings {
    ($($key:ident => ($english:literal, $italian:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub enum Key { $($key),+ }
        const ENGLISH: &[&str] = &[$($english),+];
        const ITALIAN: &[&str] = &[$($italian),+];
        #[cfg(test)]
        const KEY_NAMES: &[&str] = &[$(stringify!($key)),+];
    };
}

strings! {
    Title => ("RustTaskManager", "RustTaskManager"), Processes => ("Processes", "Processi"), Performance => ("Performance", "Prestazioni"),
    PerformancePlaceholder => ("Prestazioni", "Prestazioni"), Search => ("Search (Ctrl+F)…", "Cerca (Ctrl+F)…"), Overflow => ("⋯", "⋯"),
    App => ("App", "App"), Tree => ("Tree", "Albero"), List => ("List", "Elenco"),
    BackgroundProcesses => ("Background processes", "Processi in background"), WindowsProcesses => ("Windows processes", "Processi di Windows"),
    Name => ("Name", "Nome"), Status => ("Status", "Stato"), Cpu => ("CPU", "CPU"), Memory => ("Memory", "Memoria"), Io => ("I/O", "I/O"), Gpu => ("GPU", "GPU"),
    Pid => ("PID", "PID"), ParentPid => ("Parent process", "Processo padre"), Session => ("Session", "Sessione"), Description => ("Description", "Descrizione"),
    Publisher => ("Publisher", "Autore"), Version => ("Version", "Versione"), Signature => ("Signature", "Firma"), Path => ("Path", "Percorso"),
    CommandLine => ("Command line", "Riga di comando"), Threads => ("Threads", "Thread"), Handles => ("Handles", "Handle"),
    WorkingSet => ("Working set", "Set di lavoro"), PeakWorkingSet => ("Peak working set", "Picco set di lavoro"),
    IoRead => ("I/O reads", "Letture I/O"), IoWrite => ("I/O writes", "Scritture I/O"), CpuTime => ("CPU time", "Tempo CPU"), WindowTitle => ("Window title", "Titolo finestra"),
    NotResponding => ("Not responding", "Non risponde"), Suspended => ("Suspended", "Sospeso"), Pending => ("Pending", "In sospeso"),
    Signed => ("Signed", "Firmato"), Unsigned => ("Unsigned", "Non firmato"), InvalidSignature => ("Invalid signature", "Firma non valida"), Unknown => ("Unknown", "Sconosciuto"),
    Disk => ("Disk", "Disco"), ProcessSingular => ("process", "processo"), ProcessPlural => ("processes", "processi"), Of => ("of", "di"),
    Pause => ("Paused", "In pausa"), Refresh => ("Refresh speed", "Velocità aggiornamento"), Seconds => ("s", "s"),
    Percent => ("%", "%"), Megabytes => ("MB", "MB"), Gigabytes => ("GB", "GB"), MegabytesPerSecond => ("MB/s", "MB/s"),
    NewTask => ("Run new task…", "Esegui nuova attività…"), RestartExplorer => ("Restart Windows Explorer", "Riavvia Esplora risorse"),
    RestartAsAdmin => ("Restart as administrator", "Riavvia come amministratore"), AlwaysOnTop => ("Always on top", "Sempre in primo piano"),
    CompactMode => ("Compact mode", "Modalità compatta"), ReplaceTaskManager => ("Replace Windows Task Manager", "Sostituisci Gestione attività di Windows"),
    About => ("About", "Informazioni"), SortAscending => ("▴", "▴"), SortDescending => ("▾", "▾"),
    // performance view
    Utilization => ("Utilization", "Utilizzo"), KernelTime => ("Kernel time", "Tempo kernel"), Speed => ("Speed", "Velocità"),
    MaxSpeed => ("Base speed", "Velocità di base"), Uptime => ("Up time", "Tempo di attività"), Overall => ("Overall", "Totale"),
    LogicalProcessors => ("Logical processors", "Processori logici"), CpuUtilization => ("% Utilization", "% utilizzo"),
    MemoryUsage => ("Memory usage", "Utilizzo memoria"), InUse => ("In use", "In uso"), Available => ("Available", "Disponibile"),
    PagingFile => ("Paging file", "File di paging"),
    Committed => ("Committed", "Impegnata"), Standby => ("Standby (cached)", "Standby (cache)"), Modified => ("Modified", "Modificata"),
    Free => ("Free", "Libera"), PagedPool => ("Paged pool", "Pool di paging"), NonPagedPool => ("Non-paged pool", "Pool non di paging"),
    Compressed => ("Compressed", "Compressa"), MemoryComposition => ("Memory composition", "Composizione memoria"),
    ActiveTime => ("Active time", "Tempo attivo"), TransferRate => ("Transfer rate", "Velocità trasferimento"),
    ReadRate => ("Read speed", "Velocità lettura"), WriteRate => ("Write speed", "Velocità scrittura"), Throughput => ("Throughput", "Velocità effettiva"),
    Sent => ("Send", "Invio"), Received => ("Receive", "Ricezione"), LinkSpeed => ("Link speed", "Velocità collegamento"),
    DedicatedMemory => ("Dedicated GPU memory", "Memoria GPU dedicata"), SharedMemory => ("Shared GPU memory", "Memoria GPU condivisa"),
    Temperature => ("Temperature", "Temperatura"), Engines => ("Engines", "Motori"),
    KilobytesPerSecond => ("KB/s", "KB/s"), GigabytesPerSecond => ("GB/s", "GB/s"),
    BitsPerSecond => ("bps", "bps"), KilobitsPerSecond => ("Kbps", "Kbps"),
    MegabitsPerSecond => ("Mbps", "Mbps"), GigabitsPerSecond => ("Gbps", "Gbps"),
    Megahertz => ("MHz", "MHz"), Gigahertz => ("GHz", "GHz"), Celsius => ("°C", "°C"), Unavailable => ("—", "—"),
    // process actions
    EndTask => ("End task\tDel", "Termina attività\tDel"), EndTree => ("End process tree\tShift+Del", "Termina albero dei processi\tShift+Del"),
    EndAllInstances => ("End all instances of \"{name}\"", "Termina tutte le istanze di \"{name}\""),
    Suspend => ("Suspend", "Sospendi"), Resume => ("Resume", "Riprendi"), RestartProcess => ("Restart", "Riavvia"),
    Priority => ("Priority", "Priorità"), PriorityIdle => ("Idle", "Bassa"), PriorityBelowNormal => ("Below normal", "Inferiore al normale"),
    PriorityNormal => ("Normal", "Normale"), PriorityAboveNormal => ("Above normal", "Superiore al normale"), PriorityHigh => ("High", "Alta"),
    PriorityRealtime => ("Realtime", "Tempo reale"), Affinity => ("Affinity…", "Affinità…"), EfficiencyMode => ("Efficiency mode", "Modalità efficienza"),
    OpenFileLocation => ("Open file location", "Apri percorso file"), FileProperties => ("Properties", "Proprietà"),
    CopyCommandLine => ("Copy command line", "Copia riga di comando"), CreateMemoryDump => ("Create dump file", "Crea file di dump"),
    PickWindow => ("Select window", "Seleziona finestra"), ConfirmEndTask => ("End the selected tasks?", "Terminare le attività selezionate?"),
    ConfirmEndTree => ("End the selected process trees?", "Terminare gli alberi dei processi selezionati?"), ConfirmEndAll => ("End all instances?", "Terminare tutte le istanze?"),
    ConfirmRestart => ("Restart this process?", "Riavviare questo processo?"), ConfirmRealtime => ("Set Realtime priority?", "Impostare la priorità in tempo reale?"),
    RealtimeWarning => ("Realtime priority can make Windows unresponsive.", "La priorità in tempo reale può bloccare Windows."),
    SkipEndConfirmation => ("Don't ask again", "Non chiedere più"), ConfirmHung => ("{name} is not responding. End it?", "{name} non risponde. Terminarlo?"),
    AndOthers => ("and {count} more", "e altri {count}"), CancelAction => ("Cancel", "Annulla"), ConfirmAction => ("OK", "OK"),
    ActionFailed => ("The process action failed", "Operazione sul processo non riuscita"), AccessDenied => ("Access denied", "Accesso negato"),
    AccessDeniedDetail => ("Windows denied access. An administrator may have permission to perform this action.", "Windows ha negato l'accesso. Un amministratore potrebbe avere l'autorizzazione per eseguire questa operazione."),
    DumpCreated => ("Dump file created", "File di dump creato"), AffinityAll => ("All", "Tutti"), ProcessorNumber => ("CPU {index}", "CPU {index}"),
    ProtectedProcess => ("Windows protects this system-critical process.", "Windows protegge questo processo essenziale per il sistema."),
    // windows integration
    CpuPercentPerCore => ("CPU % per core (100% = one logical core)", "CPU % per core (100% = un core logico)"),
    FilterSessionMenu => ("Show only this session", "Mostra solo questa sessione"),
    FilterUserMenu => ("Show only this user", "Mostra solo questo utente"),
    MinimizeToTray => ("Minimize to notification area", "Riduci a icona nell'area di notifica"),
    ReplaceTaskManagerOther => ("Replace Windows Task Manager (other program)", "Sostituisci Gestione attività di Windows (altro programma)"),
    TrayShow => ("Show", "Mostra"),
    TrayExit => ("Exit", "Esci"),
    IfeoEnableTitle => ("Replace Windows Task Manager?", "Sostituire Gestione attività di Windows?"),
    IfeoEnableBody => ("Ctrl+Shift+Esc and every \"Task Manager\" entry in Windows will open RustTaskManager instead of taskmgr.exe.\n\nMoving or deleting rtm.exe will break those shortcuts until you turn this option off.\n\nTo undo later, uncheck \"Replace Windows Task Manager\" in this menu or delete the Debugger value under HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe.", "Ctrl+Shift+Esc e ogni voce \"Gestione attività\" di Windows apriranno RustTaskManager al posto di taskmgr.exe.\n\nSe sposti o elimini rtm.exe, questi collegamenti non funzioneranno finché non disattivi questa opzione.\n\nPer annullare in seguito, deseleziona \"Sostituisci Gestione attività di Windows\" in questo menu o elimina il valore Debugger in HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe."),
    IfeoEnableButton => ("Replace Task Manager", "Sostituisci Gestione attività"),
    IfeoOtherTitle => ("Another program currently replaces Task Manager", "Un altro programma sostituisce già Gestione attività"),
    IfeoOtherCurrent => ("Current Task Manager replacement:", "Programma che sostituisce Gestione attività:"),
    IfeoOverwriteButton => ("Replace anyway", "Sostituisci comunque"),
    InstallWithoutReplacingButton => ("Install without replacing", "Installa senza sostituire"),
    IfeoUnsafeTitle => ("Cannot replace Task Manager from this location", "Impossibile sostituire Gestione attività da questo percorso"),
    IfeoUnsafeTempBody => ("RustTaskManager is running from a temporary folder. Copy rtm.exe to a permanent folder (such as Program Files) before replacing Windows Task Manager.", "RustTaskManager è in esecuzione da una cartella temporanea. Copia rtm.exe in una cartella permanente, ad esempio Program Files, prima di sostituire Gestione attività di Windows."),
    IfeoUnsafeDebugBody => ("RustTaskManager is running from a debug build folder (target\\debug). Use a release build in a permanent folder before replacing Windows Task Manager.", "RustTaskManager è in esecuzione da una cartella di compilazione debug (target\\debug). Usa una compilazione release in una cartella permanente prima di sostituire Gestione attività di Windows."),
    IfeoErrorTitle => ("Could not update the Task Manager replacement", "Impossibile aggiornare la sostituzione di Gestione attività"),
    RunTaskTitle => ("Run new task", "Esegui nuova attività"),
    RunTaskPrompt => ("Type the name of a program, folder, document, or Internet resource, and Windows will open it for you.", "Digita il nome di un programma, una cartella, un documento o una risorsa Internet da aprire con Windows."),
    RunTaskOpen => ("Open:", "Apri:"),
    RunTaskAdmin => ("Create this task with administrative privileges", "Crea attività con privilegi amministrativi"),
    RunTaskErrorTitle => ("Windows cannot find", "Windows non riesce a trovare"),
    RunTaskFilterPrograms => ("Programs", "Programmi"),
    RunTaskFilterAll => ("All files", "Tutti i file"),
    Browse => ("Browse…", "Sfoglia…"),
    Ok => ("OK", "OK"),
    Cancel => ("Cancel", "Annulla"),
    AboutLicense => ("License", "Licenza"),
    AboutSelfUsage => ("Current resource usage", "Utilizzo attuale delle risorse"),
    AboutPrivateMemory => ("Private memory", "Memoria privata"),
    // ui automation
    UiaTabs => ("Tabs", "Schede"),
    UiaMoreOptions => ("More options", "Altre opzioni"),
    UiaViewMode => ("View mode", "Modalità di visualizzazione"),
    UiaColumnHeaders => ("Column headers", "Intestazioni colonne"),
    UiaResources => ("Resources", "Risorse"),
    UiaGraphView => ("Graph view", "Vista grafico"),
    UiaTopProcesses => ("Top processes", "Processi principali"),
    // command palette
    CommandPalette => ("Command palette\tCtrl+K", "Raccolta comandi\tCtrl+K"),
    // settings page
    Settings => ("Settings…\tCtrl+,", "Impostazioni…\tCtrl+,"), SettingsTitle => ("Settings", "Impostazioni"),
    Back => ("Back", "Indietro"), UiaSettings => ("Settings", "Impostazioni"),
    // settings page content
    SettingsSectionGeneral => ("General", "Generale"),
    SettingsSectionAppearance => ("Appearance", "Aspetto"),
    SettingsSectionWindows => ("Windows integration", "Integrazione con Windows"),
    SettingsSectionMonitoring => ("Monitoring", "Monitoraggio"),
    SettingsSectionPrivacy => ("Privacy and network", "Privacy e rete"),
    SettingsSectionAbout => ("About", "Informazioni"),
    SettingRefreshTitle => ("Refresh interval", "Frequenza di aggiornamento"),
    SettingRefreshDesc => ("How often process and performance data is refreshed. More frequent updates use more CPU.", "Ogni quanto si rileggono processi e prestazioni. Più è frequente, più l'app usa la CPU."),
    SettingRefreshHalf => ("0.5 s", "0,5 s"),
    SettingRefreshOne => ("1 s", "1 s"),
    SettingRefreshTwo => ("2 s", "2 s"),
    SettingRefreshFive => ("5 s", "5 s"),
    SettingConfirmEndTitle => ("Confirm before ending a process", "Chiedi conferma prima di terminare un processo"),
    SettingConfirmEndDesc => ("Ending a process may cause you to lose unsaved data.", "Terminare un processo può far perdere i dati non salvati."),
    SettingAlwaysOnTopDesc => ("Keeps the window above all other windows.", "Tiene la finestra sopra tutte le altre."),
    SettingCompactDesc => ("Shows a smaller window with essential information.", "Mostra una finestra più piccola con l'essenziale."),
    SettingMinimizeToTrayDesc => ("Keeps the app in the notification area instead of the taskbar when minimized.", "Quando riduci a icona, l'app resta nell'area di notifica invece che nella barra delle applicazioni."),
    SettingCpuPerCoreTitle => ("CPU usage as a percentage of one core", "CPU come percentuale di un core"),
    SettingCpuPerCoreDesc => ("When enabled, 100% represents one logical core, so a process can exceed 100%. When disabled, 100% represents the entire CPU.", "Con questa opzione 100% è un core logico, quindi un processo può superare il 100%. Senza, 100% è tutta la CPU."),
    SettingThemeTitle => ("Theme", "Tema"),
    SettingThemeDesc => ("Choose System to use the Windows theme.", "Con Sistema l'app usa il tema di Windows."),
    SettingThemeSystem => ("System", "Sistema"),
    SettingThemeLight => ("Light", "Chiaro"),
    SettingThemeDark => ("Dark", "Scuro"),
    SettingReplaceDesc => ("Creates an IFEO (Image File Execution Options) registry entry so Ctrl+Shift+Esc opens RustTaskManager. The app must be installed in Program Files.", "Imposta una voce IFEO (Image File Execution Options) nel registro, così Ctrl+Shift+Esc apre RustTaskManager. Serve l'app installata in Programmi."),
    SettingStartWithWindowsDesc => ("Starts the app at sign-in, minimized to the notification area.", "Avvia l'app all'accesso, ridotta nell'area di notifica."),
    SettingRecordDesc => ("Collects data while the window is hidden so you can see what happened earlier. Uses some CPU and memory.", "Raccoglie i dati anche con la finestra nascosta, per vedere cosa è successo prima. Usa un po' di CPU e memoria."),
    SettingRulesTitle => ("Persistent rules", "Regole persistenti"),
    SettingRulesDesc => ("Priority and affinity settings reapplied to a program whenever it starts.", "Priorità e affinità che l'app riapplica a un programma ogni volta che si avvia."),
    SettingRulesButton => ("Manage rules…", "Gestisci regole…"),
    SettingUpdatesDesc => ("Periodically checks GitHub for a new version. Disabled until you turn it on. It downloads an update only when you click to install it.", "Contatta ogni tanto GitHub per cercare una nuova versione. Resta disattivato finché non lo attivi. Scarica un aggiornamento solo quando fai clic per installarlo."),
    SettingUpdatesNowTitle => ("Check now", "Controlla ora"),
    SettingUpdatesNowDesc => ("Check for a new version now.", "Cerca subito una nuova versione."),
    SettingVtTitle => ("VirusTotal", "VirusTotal"),
    SettingVtDesc => ("Compares a file's hash (digital fingerprint) with the VirusTotal database. Requires your free API key.", "Confronta l'hash (l'impronta digitale) di un file con il database di VirusTotal. Serve la tua chiave API gratuita."),
    SettingVtAdd => ("Add key…", "Aggiungi chiave…"),
    SettingVtEdit => ("Edit key…", "Modifica chiave…"),
    SettingAboutTitle => ("About RustTaskManager", "Informazioni su RustTaskManager"),
    SettingAboutDesc => ("Version, licenses, and repository address.", "Versione, licenze e indirizzo del repository."),
    SettingThemeActiveTitle => ("Current theme", "Tema in uso"),
    SettingThemeActiveDesc => ("With System selected, this follows your Windows theme.", "Con Sistema è il tema scelto in Windows."),
    SettingVtStatusTitle => ("VirusTotal API key", "Chiave API di VirusTotal"),
    SettingVtStatusDesc => ("Shows whether you have saved your key.", "Indica se hai già salvato la tua chiave."),
    SettingVtKeySaved => ("Key saved", "Chiave salvata"),
    SettingVtKeyNone => ("No key", "Nessuna chiave"),
    SettingLicenseTitle => ("License", "Licenza"),
    SettingLicenseDesc => ("You can use the app under either of the two listed licenses.", "Puoi usare il programma con una delle due licenze indicate."),
    SettingRepoTitle => ("Repository", "Repository"),
    SettingRepoDesc => ("Source code on GitHub: https://github.com/Franz-89/RustTaskManager", "Il codice sorgente è su GitHub: https://github.com/Franz-89/RustTaskManager"),
    SettingRepoButton => ("Open in browser", "Apri nel browser"),
    PaletteCue => ("Search commands or processes, or type port or kill…", "Cerca comandi o processi oppure digita port o kill…"),
    PaletteNoResults => ("No matches", "Nessun risultato"),
    PaletteFindPort => ("Find port owner", "Trova proprietario porta"),
    PalettePortPrompt => ("Enter a port number from 1 to 65535", "Immetti un numero di porta da 1 a 65535"),
    PalettePortError => ("Could not read the Windows socket tables", "Impossibile leggere le tabelle socket di Windows"),
    PaletteNoPortOwners => ("No processes own this local port", "Nessun processo usa questa porta locale"),
    PaletteKillPrompt => ("Enter a process name or PID", "Immetti un nome di processo o un PID"),
    PaletteEndMatches => ("End all matches ({count})", "Termina tutti i risultati ({count})"),
    PaletteFocusSearch => ("Focus search\tCtrl+F", "Vai alla ricerca\tCtrl+F"),
    PaletteFocusTable => ("Focus process table\tTab", "Vai alla tabella processi\tTab"),
    PaletteClearSearch => ("Clear search\tEsc", "Cancella ricerca\tEsc"),
    PaletteSampleNow => ("Refresh now\tF5", "Aggiorna ora\tF5"),
    PaletteCloseWindow => ("Close window\tAlt+F4", "Chiudi finestra\tAlt+F4"),
    PaletteForceEndTask => ("Force end task", "Forza termine attività"),
    PaletteEndAllInstances => ("End all instances", "Termina tutte le istanze"),
    PalettePerCore => ("Toggle per-core CPU view\tC", "Cambia vista CPU per core\tC"),
    // security review
    IfeoUnsafeLocationBody => ("To replace Windows Task Manager, rtm.exe must be in a protected folder on a local fixed drive, such as C:\\Program Files\\RustTaskManager\\. Copy rtm.exe there, start it from that folder and try again.", "Per sostituire Gestione attività di Windows, rtm.exe deve trovarsi in una cartella protetta su un'unità locale fissa, ad esempio C:\\Program Files\\RustTaskManager\\. Copia rtm.exe in tale cartella, avvialo da lì e riprova."),
    IfeoChangedBody => ("The Task Manager replacement changed while this request was waiting. No change was made.", "Il programma che sostituisce Gestione attività è cambiato durante l'attesa. Nessuna modifica apportata."),
    ConfirmSuspend => ("Suspend the selected processes?", "Sospendere i processi selezionati?"),
    OwnProcess => ("RustTaskManager cannot do this to itself.", "RustTaskManager non può eseguire questa operazione su se stesso."),
    // diagnosis view
    Diagnosis => ("Diagnosis", "Diagnosi"), Network => ("Network", "Rete"), DiskIo => ("Disk I/O", "I/O disco"),
    Minutes => ("min", "min"), Hours => ("h", "h"),
    DiagTimeline => ("Timeline", "Cronologia"), DiagLastMinutes => ("last {count} min", "ultimi {count} min"),
    DiagLive => ("Live", "In tempo reale"), DiagWaiting => ("Waiting for the first samples…", "In attesa dei primi campioni…"),
    DiagFindings => ("Problems found ({count})", "Problemi rilevati ({count})"),
    DiagNoFindings => ("No problems found. Your PC looks healthy.", "Nessun problema rilevato. Il PC sembra funzionare correttamente."),
    DiagStarted => ("Since {time}", "Da {time}"), DiagResolved => ("Resolved at {time}", "Risolto alle {time}"),
    DiagShow => ("Show", "Mostra"), DiagEndTask => ("End task", "Termina attività"),
    DiagAtTime => ("At {time}", "Alle {time}"),
    DiagNoProcessData => ("No per-process data was recorded at this moment.", "Nessun dato per processo registrato in questo momento."),
    DiagGap => ("No samples (paused or hidden)", "Nessun campione (in pausa o nascosto)"),
    DiagFindingsList => ("Problems found", "Problemi rilevati"), DiagTimelineCursor => ("Timeline cursor", "Cursore cronologia"),
    DiagDetails => ("Details at the cursor", "Dettagli al cursore"), DiagWhoBar => ("Who uses…", "Chi usa…"),
    FindingCpuHogTitle => ("{name} has been using {amount} for {duration}", "{name} usa {amount} da {duration}"),
    FindingCpuHogHelp => ("It may be stuck in a loop. If it does not respond, end it.", "Potrebbe essere bloccato in un ciclo. Se non risponde, terminalo."),
    CpuAmountFull => ("a full CPU core", "un intero core CPU"), CpuAmountCores => ("{count} CPU cores", "{count} core CPU"),
    FindingMemoryGrowthTitle => ("{name} keeps using more memory", "{name} continua a usare più memoria"),
    FindingMemoryGrowthHelp => ("Its memory grows by about {rate} each minute, which can mean a leak. Restart it if it keeps growing.", "La memoria aumenta di circa {rate} al minuto, forse a causa di una perdita. Riavvialo se continua ad aumentare."),
    FindingHandleGrowthTitle => ("{name} keeps opening more handles", "{name} continua ad aprire altri handle"),
    FindingHandleGrowthHelp => ("It gains about {count} handles each minute without releasing them. Restart it if the number keeps climbing.", "Apre circa {count} handle al minuto senza rilasciarli. Riavvialo se il numero continua a crescere."),
    FindingNotRespondingTitle => ("{name} is not responding", "{name} non risponde"),
    FindingNotRespondingHelp => ("Its window stopped answering. Wait a moment, and end it if it stays frozen.", "La finestra non risponde più. Attendi qualche istante e terminalo se rimane bloccato."),
    FindingCommitTitle => ("Memory commitment is at {percent} of the limit", "La memoria impegnata è al {percent} del limite"),
    FindingCommitHelp => ("Programs may fail to get memory. Close programs you do not need, or restart the heaviest one.", "I programmi potrebbero non ottenere memoria. Chiudi quelli che non usi o riavvia quello più pesante."),
    FindingMemoryLowTitle => ("Only {percent} of memory is free", "Solo il {percent} della memoria è libero"),
    FindingMemoryLowHelp => ("Windows will slow down as it swaps to disk. Close programs you do not need.", "Windows rallenterà usando il disco come memoria. Chiudi i programmi che non usi."),
    FindingPagingTitle => ("Windows is reading memory back from disk", "Windows sta rileggendo la memoria dal disco"),
    FindingPagingHelp => ("About {count} pages per second are loaded from disk. Close programs, or add more memory.", "Circa {count} pagine al secondo vengono caricate dal disco. Chiudi i programmi o aggiungi memoria."),
    FindingPagefileTitle => ("The paging file is almost full and Windows keeps reading from disk", "Il file di paging è quasi pieno e Windows continua a leggere dal disco"),
    FindingPagefileHelp => ("The paging file is {percent} full ({usage}) and about {count} pages per second are loaded from disk. Close programs, or add more memory.", "Il file di paging è pieno al {percent} ({usage}) e circa {count} pagine al secondo vengono caricate dal disco. Chiudi i programmi o aggiungi memoria."),
    FindingDiskTitle => ("Disk {name} is busy {percent} of the time", "Il disco {name} è occupato per il {percent} del tempo"),
    FindingDiskHelp => ("Programs may wait for it. Look for the process that uses the disk most, and pause big transfers.", "I programmi potrebbero dover attendere. Cerca il processo che usa di più il disco e sospendi i trasferimenti grandi."),
    FindingGpuTitle => ("{name} is working at {percent}", "{name} è utilizzato al {percent}"),
    FindingGpuHelp => ("A game, video or render may be using all of it. Close that program if the system feels slow.", "Un gioco, un video o un rendering potrebbe usarlo interamente. Chiudi il programma se il sistema è lento."),
    WhoUses => ("Who uses…", "Chi usa…"), WhoDrop => ("Drop a file here to see which programs use it", "Trascina qui un file per vedere quali programmi lo usano"),
    WhoPort => ("Port", "Porta"), WhoFind => ("Find", "Trova"), WhoSearching => ("Searching…", "Ricerca in corso…"),
    WhoResultsFor => ("Who uses {target}", "Chi usa {target}"), WhoClose => ("Close", "Chiudi"),
    WhoNoUsers => ("No program is using this file.", "Nessun programma usa questo file."),
    WhoFolder => ("Folders are not supported yet. Drop a file instead.", "Le cartelle non sono ancora supportate. Trascina un file."),
    WhoError => ("Could not find out who uses this.", "Impossibile stabilire chi lo usa."),
    WhoBrowseTitle => ("Choose a file", "Scegli un file"),
    WhoKindApplication => ("Application", "Applicazione"), WhoKindService => ("Service {name}", "Servizio {name}"),
    WhoKindExplorer => ("Windows Explorer", "Esplora risorse"), WhoKindConsole => ("Console program", "Programma console"),
    WhoKindCritical => ("System process", "Processo di sistema"), PortListening => ("listening", "in ascolto"),
    PortConnected => ("connected", "connesso"), PortProcessGone => ("Process {pid} (not running)", "Processo {pid} (non in esecuzione)"),
    RecordInBackground => ("Record history in background", "Registra cronologia in background"),
    // phase 4: startup tab
    Startup => ("Startup", "Avvio"), StartupImpact => ("Startup impact", "Impatto all'avvio"), StartupSource => ("Source", "Origine"),
    StartupEnabled => ("Enabled", "Abilitato"), StartupDisabled => ("Disabled", "Disabilitato"),
    StartupDisabledByPolicy => ("Disabled by policy", "Disabilitato dai criteri"),
    StartupEnabling => ("Enabling…", "Abilitazione…"), StartupDisabling => ("Disabling…", "Disabilitazione…"),
    StartupEnable => ("Enable", "Abilita"), StartupDisable => ("Disable", "Disabilita"),
    StartupManageInServices => ("Manage in Services", "Gestisci in Servizi"), StartupCopyCommand => ("Copy command", "Copia comando"),
    StartupImpactHigh => ("High", "Alto"), StartupImpactMedium => ("Medium", "Medio"), StartupImpactLow => ("Low", "Basso"),
    StartupImpactNotMeasured => ("Not measured", "Non misurato"),
    StartupSourceRegistryUser => ("Registry (user)", "Registro (utente)"),
    StartupSourceRegistryMachine => ("Registry (machine)", "Registro (computer)"),
    StartupSourceRunOnceUser => ("Registry (user, once)", "Registro (utente, una volta)"),
    StartupSourceRunOnceMachine => ("Registry (machine, once)", "Registro (computer, una volta)"),
    StartupSourceFolder => ("Startup folder", "Cartella Esecuzione automatica"), StartupSourceStoreApp => ("Store app", "App dello Store"),
    StartupSourceTask => ("Scheduled task", "Attività pianificata"), StartupSourceService => ("Service", "Servizio"),
    StartupLoading => ("Reading startup entries…", "Lettura elementi di avvio…"), StartupEmpty => ("No startup entries.", "Nessun elemento di avvio."),
    StartupNoMatches => ("No startup entry matches the search.", "Nessun elemento di avvio corrisponde alla ricerca."),
    StartupCouldNotRead => ("Could not read: {sources}", "Impossibile leggere: {sources}"),
    StartupActionFailed => ("The startup entry could not be changed", "Impossibile modificare l'elemento di avvio"),
    StartupSummary => ("{count} entries · {disabled} disabled", "{count} elementi · {disabled} disabilitati"),
    StartupImpactDetail => ("Startup impact {impact}: CPU {cpu}, disk {io}, measured {date}", "Impatto all'avvio {impact}: CPU {cpu}, disco {io}, misurato {date}"),
    StartupImpactNone => ("Startup impact has not been measured yet. It is measured when the program starts with Windows.", "L'impatto all'avvio non è ancora stato misurato. Viene misurato quando il programma si avvia con Windows."),
    StartupNeedsAdmin => ("Administrator rights are needed", "Sono necessari diritti di amministratore"),
    StartupTabList => ("Startup entries", "Elementi di avvio"), StartupKilobytes => ("KB", "KB"),
    StartWithWindows => ("Start with Windows (in the notification area)", "Avvia con Windows (nell'area di notifica)"),
    StartWithWindowsUnsafeTitle => ("Cannot start from this location", "Impossibile avviare da questo percorso"),
    StartWithWindowsUnsafeTempBody => ("RustTaskManager is running from a temporary folder. Copy rtm.exe to a permanent folder before turning this on.", "RustTaskManager è in esecuzione da una cartella temporanea. Copia rtm.exe in una cartella permanente prima di attivare questa opzione."),
    StartWithWindowsUnsafeDebugBody => ("RustTaskManager is running from a debug build folder (target\\debug). Use a release build in a permanent folder before turning this on.", "RustTaskManager è in esecuzione da una cartella di compilazione debug (target\\debug). Usa una compilazione release in una cartella permanente prima di attivare questa opzione."),
    StartWithWindowsUnsafeOtherBody => ("RustTaskManager is running from a location that cannot be used to start with Windows. Copy rtm.exe to a folder on a local drive and try again.", "RustTaskManager è in esecuzione da un percorso che non può essere usato per l'avvio con Windows. Copia rtm.exe in una cartella su un'unità locale e riprova."),
    StartWithWindowsFailed => ("Could not change the Start with Windows setting", "Impossibile modificare l'impostazione di avvio con Windows"),
    // phase 4: services tab
    Services => ("Services", "Servizi"), SvcDisplayName => ("Display name", "Nome visualizzato"), SvcStartupType => ("Startup type", "Tipo di avvio"),
    SvcHostProcess => ("Host process", "Processo host"), SvcAccount => ("Account", "Account"),
    SvcPublisherMicrosoft => ("Microsoft", "Microsoft"), SvcPublisherOther => ("Other", "Altro"),
    SvcRunning => ("Running", "In esecuzione"), SvcStopped => ("Stopped", "Arrestato"), SvcPaused => ("Paused", "In pausa"),
    SvcStarting => ("Starting…", "Avvio…"), SvcStopping => ("Stopping…", "Arresto…"), SvcRestarting => ("Restarting…", "Riavvio…"),
    SvcChanging => ("Changing…", "Modifica…"),
    SvcStartAutomatic => ("Automatic", "Automatico"), SvcStartAutomaticDelayed => ("Automatic (delayed)", "Automatico (avvio ritardato)"),
    SvcStartAutomaticTrigger => ("Automatic (trigger)", "Automatico (trigger)"), SvcStartManual => ("Manual", "Manuale"),
    SvcStartManualTrigger => ("Manual (trigger)", "Manuale (trigger)"), SvcStartDisabled => ("Disabled", "Disabilitato"),
    SvcStartBoot => ("Boot", "Avvio"), SvcStartSystem => ("System", "Sistema"),
    SvcStart => ("Start", "Avvia"), SvcStop => ("Stop", "Arresta"), SvcRestart => ("Restart", "Riavvia"),
    SvcStartupTypeMenu => ("Startup type", "Tipo di avvio"), SvcGoToProcess => ("Go to process", "Vai al processo"),
    SvcOpenConsole => ("Open Services", "Apri Servizi"), SvcNonMicrosoft => ("Non-Microsoft only", "Solo non Microsoft"),
    SvcDependsOn => ("Depends on", "Dipende da"), SvcRequiredBy => ("Required by", "Richiesto da"), SvcNone => ("none", "nessuno"),
    SvcLoading => ("Reading services…", "Lettura servizi…"), SvcNoDescription => ("No description available.", "Nessuna descrizione disponibile."),
    SvcListFailed => ("Could not read the services: {error}", "Impossibile leggere i servizi: {error}"),
    SvcConfirmStop => ("Stop {name} and the services that depend on it?", "Arrestare {name} e i servizi che ne dipendono?"),
    SvcConfirmRestart => ("Restart {name} and the services that depend on it?", "Riavviare {name} e i servizi che ne dipendono?"),
    SvcConfirmDisable => ("Disable {name}?", "Disabilitare {name}?"),
    SvcConfirmDisableBody => ("{name} is part of Windows. Disabling it can turn off features or keep Windows from working correctly.", "{name} fa parte di Windows. Disabilitarlo può disattivare funzionalità o impedire il corretto funzionamento di Windows."),
    SvcActionFailed => ("The service action failed", "Operazione sul servizio non riuscita"), SvcList => ("Services list", "Elenco servizi"),
    SvcNoProcess => ("This service is not running.", "Questo servizio non è in esecuzione."),
    // phase 4: users and sessions
    User => ("User", "Utente"), UsersMenu => ("Users", "Utenti"), SessionDisconnect => ("Disconnect", "Disconnetti"),
    SessionLogoff => ("Log off", "Disconnetti utente"), SessionThis => ("this session", "questa sessione"),
    SessionActive => ("active", "attiva"), SessionDisconnected => ("disconnected", "disconnessa"), SessionOtherState => ("idle", "inattiva"),
    SessionConfirmDisconnect => ("Disconnect {user}?", "Disconnettere {user}?"),
    SessionConfirmDisconnectBody => ("The programs of this session keep running.", "I programmi di questa sessione continuano a essere eseguiti."),
    SessionConfirmLogoff => ("Log off {user}?", "Disconnettere l'utente {user}?"),
    SessionConfirmLogoffBody => ("The programs of this session will be closed and unsaved work may be lost.", "I programmi di questa sessione verranno chiusi e il lavoro non salvato potrebbe andare perso."),
    SessionLogoffCurrent => ("You will be signed out and unsaved work may be lost.", "La sessione verrà disconnessa e il lavoro non salvato potrebbe andare perso."),
    SessionFailed => ("The session action failed", "Operazione sulla sessione non riuscita"),
    // phase 4: persistent rules
    RuleRemember => ("Remember for this program…", "Ricorda per questo programma…"), RulesMenu => ("Rules…", "Regole…"),
    RuleConfirmTitle => ("Remember these settings for {name}?", "Ricordare queste impostazioni per {name}?"),
    RuleConfirmBody => ("They are applied every time {name} starts, while RustTaskManager is running.", "Vengono applicate ogni volta che {name} si avvia, mentre RustTaskManager è in esecuzione."),
    RuleOnlyThisPath => ("Only for this path", "Solo per questo percorso"), RuleRememberButton => ("Remember", "Ricorda"),
    RuleSettingPriority => ("Priority", "Priorità"), RuleSettingAffinity => ("Affinity", "Affinità"),
    RuleSettingEfficiency => ("Efficiency mode", "Modalità efficienza"), RuleOn => ("on", "attiva"), RuleOff => ("off", "disattiva"),
    RuleColumnProgram => ("Program", "Programma"), RuleColumnSettings => ("Settings", "Impostazioni"),
    RuleRemove => ("Remove", "Rimuovi"), RulesTitle => ("Rules", "Regole"), RulesEmpty => ("No rules yet.", "Nessuna regola."),
    RuleSaveFailed => ("Could not save the rules", "Impossibile salvare le regole"),
    RuleApplyFailed => ("Rule for {name} could not be applied: {reason}", "Impossibile applicare la regola per {name}: {reason}"),
    // phase 5: details pane, security, VirusTotal, export
    PaneGeneral => ("General", "Generale"),
    PaneNetwork => ("Network", "Rete"),
    PaneModules => ("Modules", "Moduli"),
    PaneClose => ("Close details", "Chiudi dettagli"),
    PaneTitle => ("{name} (PID {pid})", "{name} (PID {pid})"),
    PaneNothingSelected => ("Select a process to see its details.", "Seleziona un processo per visualizzarne i dettagli."),
    FieldImage => ("Image path", "Percorso immagine"),
    FieldCommandLine => ("Command line", "Riga di comando"),
    FieldWorkingDirectory => ("Working directory", "Cartella di lavoro"),
    FieldPublisher => ("Publisher", "Autore"),
    FieldVersion => ("Version", "Versione"),
    FieldSignature => ("Signature", "Firma"),
    FieldSha256 => ("SHA-256", "SHA-256"),
    FieldLocation => ("Location", "Percorso"),
    FieldStarted => ("Started", "Avviato"),
    FieldParent => ("Parent process", "Processo padre"),
    FieldUser => ("User", "Utente"),
    FieldVirusTotal => ("VirusTotal", "VirusTotal"),
    PaneComputing => ("Computing…", "Calcolo…"),
    PaneNotAvailable => ("Not available", "Non disponibile"),
    PaneUsualLocation => ("Usual location", "Percorso abituale"),
    PaneRiskAdvice => ("Programs started from a place like this are often not what they claim to be. Make sure you know this one.", "I programmi avviati da un percorso simile spesso non sono ciò che dichiarano di essere. Assicurati di conoscere questo programma."),
    Security => ("Security", "Sicurezza"),
    SecTemp => ("Runs from a temporary folder", "Eseguito da una cartella temporanea"),
    SecAppData => ("Runs from AppData", "Eseguito da AppData"),
    SecDownloads => ("Runs from Downloads", "Eseguito da Download"),
    SecDesktop => ("Runs from the Desktop", "Eseguito dal desktop"),
    SecRecycleBin => ("Runs from the Recycle Bin", "Eseguito dal Cestino"),
    SecRemovable => ("Runs from a removable drive", "Eseguito da un'unità rimovibile"),
    SecNetworkLocation => ("Runs from a network location", "Eseguito da un percorso di rete"),
    NetProtocol => ("Protocol", "Protocollo"),
    NetLocalAddress => ("Local address", "Indirizzo locale"),
    NetLocalPort => ("Local port", "Porta locale"),
    NetRemoteAddress => ("Remote address", "Indirizzo remoto"),
    NetRemotePort => ("Remote port", "Porta remota"),
    NetState => ("State", "Stato"),
    NetSent => ("Sent", "Inviati"),
    NetReceived => ("Received", "Ricevuti"),
    NetNone => ("This process has no network connections.", "Questo processo non ha connessioni di rete."),
    NetTrafficNeedsAdmin => ("Traffic per connection needs administrator rights.", "Il traffico per connessione richiede diritti di amministratore."),
    NetFailed => ("Could not read the connections: {error}", "Impossibile leggere le connessioni: {error}"),
    NetLoading => ("Reading connections…", "Lettura connessioni…"),
    TcpClosed => ("Closed", "Chiuso"),
    TcpListen => ("Listening", "In ascolto"),
    TcpSynSent => ("SYN sent", "SYN inviato"),
    TcpSynReceived => ("SYN received", "SYN ricevuto"),
    TcpEstablished => ("Established", "Stabilita"),
    TcpFinWait1 => ("FIN wait 1", "Attesa FIN 1"),
    TcpFinWait2 => ("FIN wait 2", "Attesa FIN 2"),
    TcpCloseWait => ("Close wait", "Attesa chiusura"),
    TcpClosing => ("Closing", "Chiusura"),
    TcpLastAck => ("Last ACK", "Ultimo ACK"),
    TcpTimeWait => ("Time wait", "Attesa temporizzata"),
    TcpDeleteTcb => ("Deleting", "Eliminazione"),
    ModName => ("Name", "Nome"),
    ModBase => ("Base address", "Indirizzo di base"),
    ModSize => ("Size", "Dimensione"),
    ModFilterCue => ("Filter modules", "Filtra moduli"),
    ModLoading => ("Reading modules…", "Lettura moduli…"),
    ModNone => ("No modules.", "Nessun modulo."),
    ModNoMatch => ("No module matches the filter.", "Nessun modulo corrisponde al filtro."),
    ModDenied => ("Windows does not let this program read the modules of this process.", "Windows non consente a questo programma di leggere i moduli del processo."),
    ModDeniedAdmin => ("Restart as administrator to read the modules of more processes.", "Riavvia come amministratore per leggere i moduli di più processi."),
    ModFailed => ("Could not read the modules: {error}", "Impossibile leggere i moduli: {error}"),
    ModCount => ("{count} modules", "{count} moduli"),
    DetailsMenu => ("Details	Enter", "Dettagli	Enter"),
    CheckVirusTotal => ("Check on VirusTotal", "Controlla su VirusTotal"),
    VirusTotalMenu => ("VirusTotal…", "VirusTotal…"),
    ExportMenu => ("Export snapshot…	Ctrl+S", "Esporta istantanea…	Ctrl+S"),
    VtTitle => ("VirusTotal", "VirusTotal"),
    VtClose => ("Close", "Chiudi"),
    VtIntro => ("Optional and off by default. When you check a program, only its SHA-256 hash is sent to virustotal.com, never the file itself. You need your own free API key.", "Facoltativo e disattivato per impostazione predefinita. Quando controlli un programma, viene inviato a virustotal.com solo il suo hash SHA-256, mai il file stesso. È necessaria una chiave API gratuita personale."),
    VtHowTo => ("No key yet? Create a free VirusTotal account, then open the menu with your name (top right) and choose API key. Copy the key and paste it below.", "Non hai ancora una chiave? Crea un account VirusTotal gratuito, poi apri il menu con il tuo nome in alto a destra e scegli API key. Copia la chiave e incollala qui sotto."),
    VtGetKey => ("Get a free key…", "Ottieni una chiave gratuita…"),
    VtKeyLabel => ("API key", "Chiave API"),
    VtKeySaved => ("A key is saved.", "È stata salvata una chiave."),
    VtKeyNone => ("No key is saved.", "Nessuna chiave salvata."),
    VtSave => ("Save", "Salva"),
    VtRemove => ("Remove key", "Rimuovi chiave"),
    VtSaveFailed => ("Could not save the key: {error}", "Impossibile salvare la chiave: {error}"),
    VtNeedsKey => ("Add your VirusTotal API key first (menu ⋯, VirusTotal…).", "Aggiungi prima la tua chiave API di VirusTotal (menu ⋯, VirusTotal…)."),
    VtChecking => ("Checking VirusTotal…", "Verifica su VirusTotal…"),
    VtFlagged => ("{flagged}/{total} engines flag this file", "{flagged}/{total} motori segnalano questo file"),
    VtClean => ("No engine flags this file ({total} engines)", "Nessun motore segnala questo file ({total} motori)"),
    VtUnknown => ("Unknown to VirusTotal", "Sconosciuto a VirusTotal"),
    VtRateLimit => ("VirusTotal allows few checks per minute: try again in {seconds} s", "VirusTotal consente poche verifiche al minuto: riprova tra {seconds} s"),
    VtBadKey => ("VirusTotal rejected the API key", "VirusTotal ha rifiutato la chiave API"),
    VtQuota => ("The VirusTotal quota is used up for now", "La quota di VirusTotal è per ora esaurita"),
    VtFailed => ("VirusTotal check failed: {error}", "Verifica su VirusTotal non riuscita: {error}"),
    VtOpenReport => ("Open the report", "Apri il rapporto"),
    VtHashFailed => ("Could not read the file: {error}", "Impossibile leggere il file: {error}"),
    ExportTitle => ("Export snapshot", "Esporta istantanea"),
    ExportJson => ("JSON file", "File JSON"),
    ExportText => ("Text file", "File di testo"),
    ExportDone => ("Snapshot saved to {path}", "Istantanea salvata in {path}"),
    ExportFailed => ("Could not save the snapshot: {error}", "Impossibile salvare l'istantanea: {error}"),
    ExportNoData => ("Nothing to export yet.", "Nessun dato da esportare."),
    // phase 5: handle search, network and disk columns, status bars
    NetworkNeedsAdmin => ("Network traffic per process needs administrator rights", "Il traffico di rete per processo richiede diritti di amministratore"),
    SvcSummary => ("{count} services · {running} running", "{count} servizi · {running} in esecuzione"),
    HandlesFind => ("Find handles", "Trova handle"),
    HandlesFieldCue => ("Drop a file, or type text to find open handles", "Trascina un file o digita del testo per trovare gli handle aperti"),
    HandlesFieldCueShort => ("Drop a file, or type text", "Trascina un file o digita del testo"),
    HandlesNone => ("No open handle has a name containing this text.", "Nessun handle aperto ha un nome che contiene questo testo."),
    HandlesInaccessible => ("{count} processes could not be inspected (run as administrator to include them)", "Impossibile esaminare {count} processi (esegui come amministratore per includerli)"),
    HandlesInaccessibleElevated => ("{count} protected processes could not be inspected", "Impossibile esaminare {count} processi protetti"),
    HandlesTimedOut => ("The search timed out: the list may be incomplete.", "La ricerca ha superato il tempo limite: l'elenco potrebbe essere incompleto."),
    HandlesTruncated => ("Showing {count} of {total} handles.", "Visualizzati {count} handle su {total}."),
    HandlesScanning => ("Scanning handles: {done} / {total}", "Ricerca handle: {done} / {total}"),
    HandlesCloseAction => ("Close handle", "Chiudi handle"),
    HandlesCloseHeading => ("Close this handle?", "Chiudere questo handle?"),
    HandlesCloseBody => ("Closing a handle can make the program crash or lose data.", "La chiusura di un handle può causare l'arresto del programma o la perdita di dati."),
    // update check
    UpdateCheckMenu => ("Check for updates", "Verifica aggiornamenti"),
    UpdateCheckNow => ("Check now", "Verifica ora"),
    UpdateOpenMenu => ("Open the release page ({version})", "Apri la pagina della versione ({version})"),
    UpdateAvailable => ("Update available: {version} (click here to open the release page)", "Aggiornamento disponibile: {version} (fai clic qui per aprire la pagina della versione)"),
    UpdateChecking => ("Checking for updates…", "Verifica disponibilità aggiornamenti…"),
    UpdateLatest => ("You have the latest version ({version}).", "Hai la versione più recente ({version})."),
    UpdateNewer => ("Version {version} is available.", "È disponibile la versione {version}."),
    UpdateDownload => ("Download…", "Scarica…"),
    UpdateUnavailable => ("Update information not available", "Informazioni sugli aggiornamenti non disponibili"),
    UiaPaneTabs => ("Details tabs", "Schede dettagli"),
    UpdateFailed => ("Update check failed: {error}", "Verifica aggiornamenti non riuscita: {error}"),
    UpdateAvailableInstall => ("Version {version} is available: click here to update", "Versione {version} disponibile: fai clic qui per aggiornare"),
    UpdateInstalling => ("Updating…", "Aggiornamento in corso…"),
    UpdateDone => ("Updated to version {version}", "Aggiornato alla versione {version}"),
    UpdateInstallFailedTitle => ("The update could not be installed", "Non è stato possibile installare l'aggiornamento"),
    UpdateErrorNetwork => ("The download failed. Check the connection and try again.", "Il download non è riuscito. Controlla la connessione e riprova."),
    UpdateErrorVerify => ("The downloaded file did not match the release and was discarded.", "Il file scaricato non corrisponde alla release ed è stato scartato."),
    UpdateErrorVersion => ("A newer release appeared in the meantime. Check for updates again.", "Nel frattempo è uscita un'altra versione. Controlla di nuovo gli aggiornamenti."),
    UpdateErrorReplace => ("The program file could not be replaced. The current version is still installed.", "Non è stato possibile sostituire il file del programma. La versione attuale è ancora installata."),
    UpdateErrorBroken => ("The program file could not be replaced or restored. Download RustTaskManager again from the release page.", "Non è stato possibile sostituire né ripristinare il file del programma. Scarica di nuovo RustTaskManager dalla pagina della release."),
    UpdateErrorOther => ("Unexpected error (code {error}).", "Errore imprevisto (codice {error})."),
    UpdateBalloonTitle => ("RustTaskManager {version} is available", "È disponibile RustTaskManager {version}"),
    UpdateBalloonBody => ("Click here to update.", "Fai clic qui per aggiornare."),
    UpdateInstallButton => ("Install version {version}", "Installa la versione {version}"),
    SettingUpdateNotesTitle => ("What's new", "Novità"),
    SettingUpdateNotesDesc => ("Open the release page with the list of changes.", "Apri la pagina della release con l'elenco delle modifiche."),
    UpdateNotesButton => ("Open", "Apri"),
    // Review fixes
    SvcNotRestarted => ("The service restarted, but these dependent services could not be started again:", "Il servizio è stato riavviato, ma non è stato possibile riavviare questi servizi dipendenti:"),
    VtRemoveFailed => ("Could not remove the key: {error}", "Impossibile rimuovere la chiave: {error}"),
    StartWithWindowsReplace => ("Replace the existing startup entry?", "Sostituire l'elemento di avvio esistente?"),
    StartWithWindowsReplaceBody => ("A startup entry named RustTaskManager already exists and starts something else:\n{command}\nReplace it with RustTaskManager?", "Esiste già un elemento di avvio denominato RustTaskManager che avvia un altro programma:\n{command}\nSostituirlo con RustTaskManager?"),
    // install, update and uninstall
    InstallOfferTitle => ("Install RustTaskManager", "Installa RustTaskManager"),
    UpdateOfferTitle => ("Update installation", "Aggiorna installazione"),
    InstallOfferBody => ("Copy the app to Program Files for all users on this PC. You can also do this later in Settings.", "Copia l'app in Programmi, per tutti gli utenti di questo PC. Puoi farlo anche più tardi dalle Impostazioni."),
    UpdateOfferBody => ("An older version is installed in Program Files. Updating replaces it and keeps your settings.", "In Programmi c'è una versione precedente. L'aggiornamento la sostituisce e le impostazioni restano."),
    InstallStartMenu => ("Start menu shortcut", "Collegamento nel menu Start"),
    InstallButton => ("Install", "Installa"),
    InstallNotNow => ("Not now", "Non ora"),
    UpdateButton => ("Update", "Aggiorna"),
    UninstallButton => ("Uninstall", "Disinstalla"),
    SettingInstallNotInstalled => ("Not installed", "Non installato"),
    SettingInstallInstalled => ("Installed in {path}", "Installato in {path}"),
    RepairButton => ("Repair", "Ripara"),
    SettingReplaceBroken => ("Ctrl+Shift+Esc points to a file that no longer exists", "Ctrl+Shift+Esc punta a un file che non esiste più"),
    InstallRequiredTitle => ("Installation required", "Installazione richiesta"),
    InstallRequiredBody => ("Install RustTaskManager to use this option.", "Installa RustTaskManager per usare questa opzione."),
    SettingInstallDesc => ("A copy in Program Files is required to replace Task Manager and start with Windows.", "Una copia in Programmi serve per sostituire Gestione attività e per avviarsi con Windows."),
    InstallFailedTitle => ("Couldn't install RustTaskManager", "Impossibile installare RustTaskManager"),
    InstallCancelledBody => ("Installation cancelled. Nothing was changed.", "Installazione annullata. Non è stato modificato nulla."),
    InstallAutostartFailed => ("RustTaskManager is installed, but couldn't be set to start with Windows: {error}", "RustTaskManager è installato, ma non è stato possibile attivare l'avvio con Windows: {error}"),
    InstallLaunchFailed => ("RustTaskManager is installed, but the installed copy couldn't be launched: {error}", "RustTaskManager è installato, ma non è stato possibile avviare la copia installata: {error}"),
    UninstallConfirmTitle => ("Uninstall RustTaskManager?", "Disinstallare RustTaskManager?"),
    UninstallConfirmBody => ("The Program Files folder, Start menu shortcut, and Installed apps entry will be removed. If Ctrl+Shift+Esc opens RustTaskManager, it will open Windows Task Manager again. Your settings will be kept.", "Verranno rimossi la cartella in Programmi, il collegamento nel menu Start e la voce in App installate. Se Ctrl+Shift+Esc apre RustTaskManager, tornerà ad aprire Gestione attività di Windows. Le impostazioni restano."),
    UninstallFailedTitle => ("Couldn't uninstall RustTaskManager", "Impossibile disinstallare RustTaskManager"),
    UninstallCancelledBody => ("Uninstallation cancelled. Nothing was changed.", "Disinstallazione annullata. Non è stato modificato nulla."),
    UninstallLeftoverTitle => ("Some files remain", "Alcuni file restano"),
    UninstallLeftoverBody => ("RustTaskManager has been uninstalled, but some files remain in the installation folder. You can delete them after restarting your computer.", "RustTaskManager è stato disinstallato, ma alcuni file restano nella cartella di installazione. Puoi eliminarli dopo aver riavviato il computer."),
    UninstallAutostartFailed => ("RustTaskManager is uninstalled, but couldn't be removed from Windows startup: {error}", "RustTaskManager è disinstallato, ma non è stato possibile togliere l'avvio con Windows: {error}"),
    PeerUpdateInstruction => ("An older version of RustTaskManager is open", "È aperta una versione precedente di RustTaskManager"),
    PeerUpdateBody => ("The installed copy ({installed}) is older than this one ({current}). Updating will close the open copy and launch the new version.", "La copia installata ({installed}) è più vecchia di questa ({current}). Aggiornandola, la copia aperta si chiude e si riapre la nuova versione."),
    PeerOpenInstalled => ("Open installed version", "Apri la versione installata"),
    RestoreTaskManagerButton => ("Restore Task Manager", "Ripristina Gestione attività"),
    IfeoBrokenBody => ("You can restore Windows Task Manager or, if RustTaskManager is installed, repair the replacement so Ctrl+Shift+Esc opens the installed copy.", "Puoi ripristinare Gestione attività di Windows oppure, se RustTaskManager è installato, riparare la sostituzione perché Ctrl+Shift+Esc apra la copia installata."),
    InstallIfeoFailed => ("RustTaskManager is installed, but Task Manager could not be replaced: {error} You can try again in Settings.", "RustTaskManager è installato, ma non è stato possibile sostituire Gestione attività: {error} Puoi riprovare dalle Impostazioni."),
    InstallPeerStillRunning => ("The installation is updated, but the already open copy of RustTaskManager did not close. Close it (including from the notification area using Exit) and try again.", "L'installazione è aggiornata, ma la copia di RustTaskManager già aperta non si è chiusa. Chiudila (anche dall'area di notifica, con Esci) e riprova."),
    HelpPid => ("A number Windows assigns to each running process. It distinguishes processes with the same name.", "Numero che Windows assegna a ogni processo in esecuzione. Serve a distinguere due processi con lo stesso nome."),
    HelpParentPid => ("The program that started this process. If the parent closes, the processes it started may keep running.", "Il programma che ha avviato questo processo. Se il padre viene chiuso, i processi avviati da lui possono restare attivi."),
    HelpSession => ("The user session number the process belongs to. Session 0 is reserved for Windows services.", "Numero della sessione utente a cui appartiene il processo. La sessione 0 è riservata ai servizi di Windows."),
    HelpSignature => ("Whether the program has a valid digital signature, confirming who created it and that it has not been altered.", "Se il programma ha una firma digitale valida: garantisce chi lo ha creato e che non è stato alterato."),
    HelpCommandLine => ("The full command used to start the program, including options. It can help explain what the program is doing.", "Il comando completo usato per avviare il programma, comprese le opzioni. Utile per capire cosa sta facendo."),
    HelpThreads => ("How many tasks the program can carry out in parallel. More threads let it use more CPU cores.", "Quante attività parallele svolge il programma al suo interno. Più thread permettono di sfruttare più core della CPU."),
    HelpHandles => ("How many Windows objects, such as files, keys and windows, are open. A number that keeps growing may indicate a problem.", "Quanti oggetti di Windows (file, chiavi, finestre) sono tenuti aperti. Se il numero cresce sempre può indicare un problema."),
    HelpWorkingSet => ("The RAM the process is using right now. This is the closest measure to what is generally meant by memory use.", "La memoria RAM che il processo sta usando in questo momento. È il valore più vicino a ciò che si intende per memoria usata."),
    HelpPeakWorkingSet => ("The most RAM the process has used since it started. It shows how much it needed at its busiest.", "Il massimo di RAM usata dal processo da quando è stato avviato. Mostra quanto ha richiesto nei momenti di maggior carico."),
    HelpIoRead => ("How much data the process reads each second from disks and other resources. High, sustained values can slow down the PC.", "Quanti dati il processo legge ogni secondo da dischi e altre risorse. Valori alti e costanti possono rallentare il PC."),
    HelpIoWrite => ("How much data the process writes each second to disks and other resources. High, sustained values can slow down the PC.", "Quanti dati il processo scrive ogni secondo su dischi e altre risorse. Valori alti e costanti possono rallentare il PC."),
    HelpIo => ("Input/output: the flow of data being read and written. High usage can make programs slow.", "Ingresso/uscita: il traffico di dati in lettura e scrittura. Se è alto, i programmi possono diventare lenti."),
    HelpCpuTime => ("The total processing time the CPU has spent on the process since it started, not the elapsed time.", "Il tempo totale di calcolo che il processore ha dedicato al processo da quando è partito, non il tempo trascorso."),
    HelpCpuPercentPerCore => ("Shows CPU use relative to one core, so a program using all cores can exceed 100%. When off, the total is limited to 100%.", "Mostra la CPU rispetto a un solo core: un programma che li usa tutti può superare 100%. Spenta, il totale è su 100%."),
    HelpAffinity => ("Chooses which CPU cores the program can use. Rarely needed; it can limit how much CPU the program uses.", "Sceglie su quali core della CPU può girare il programma. Serve di rado, per limitare quanta CPU può occupare."),
    HelpEfficiencyMode => ("Reduces the program's priority and resource use to leave resources for others and save battery. It may make the program slower.", "Riduce priorità e consumo del programma per lasciare risorse agli altri e risparmiare batteria. Può renderlo più lento."),
    HelpPriorityRealtime => ("The highest priority: the program goes ahead of everything else. If it uses too much CPU, Windows may freeze. Avoid using it.", "La priorità massima: il programma passa davanti a tutti. Se esagera, Windows può bloccarsi. Da evitare."),
    HelpPriority => ("How much Windows favors the program when the CPU is busy. A higher priority makes it more responsive.", "Quanto Windows favorisce il programma quando la CPU è occupata. Una priorità più alta lo rende più reattivo."),
    HelpCreateMemoryDump => ("Saves a copy of the program's memory to a file. Developers can use it to investigate the cause of an error.", "Salva su file una copia della memoria del programma. Serve agli sviluppatori per cercare la causa di un errore."),
    HelpEndTree => ("Closes the program and all processes it started. Unsaved work may be lost.", "Chiude il programma e anche tutti i processi che ha avviato. Può far perdere il lavoro non salvato."),
    HelpRuleRemember => ("Saves the chosen priority, affinity or efficiency mode and reapplies it whenever the program starts.", "Salva la priorità, l'affinità o la modalità efficienza scelte e le riapplica ogni volta che il programma si avvia."),
    HelpRulesMenu => ("A list of saved settings for individual programs, which you can review or remove.", "Elenco delle impostazioni salvate per i singoli programmi, che puoi consultare o rimuovere."),
    HelpRuleOnlyThisPath => ("The rule applies only to the program in this folder, not to others with the same name.", "La regola vale solo per il programma in questa cartella, non per altri con lo stesso nome."),
    HelpCheckVirusTotal => ("Asks VirusTotal, an online service with many antivirus programs, if the program is suspicious. Only its fingerprint is sent, not the file.", "Chiede a VirusTotal, servizio online con molti antivirus, se il programma è sospetto. Viene inviata solo la sua impronta, non il file."),
    HelpVirusTotalMenu => ("Enter your free key here to use VirusTotal. This feature is optional and stays off until you enable it.", "Qui inserisci la tua chiave gratuita per usare VirusTotal. La funzione è facoltativa e spenta finché non la attivi."),
    HelpRecordInBackground => ("Keeps recording resource use when the window is closed or minimized, so Diagnosis has data to work with.", "Continua a memorizzare l'uso delle risorse anche con la finestra chiusa o ridotta, così la Diagnosi ha dati su cui lavorare."),
    HelpReplaceTaskManager => ("Opens this program instead of Task Manager when you press Ctrl+Shift+Esc. Turn off this option to undo the change.", "Fa aprire questo programma al posto di Gestione attività con Ctrl+Maiusc+Esc. Si può annullare disattivando l'opzione."),
    HelpStartWithWindows => ("Starts the program when the PC starts, minimized beside the clock, so recording begins right away.", "Avvia il programma all'accensione del PC, ridotto a icona accanto all'orologio, così la cronologia parte subito."),
    HelpMinimizeToTray => ("When you minimize the window, the program stays beside the clock instead of on the taskbar.", "Quando riduci la finestra, il programma resta accanto all'orologio invece che nella barra delle applicazioni."),
    HelpSuspended => ("The process is frozen: it still exists but does nothing until you resume it.", "Il processo è congelato: esiste ancora ma non esegue nulla, finché non lo riprendi."),
    HelpHandlesFind => ("Finds which programs have a file or folder open. Useful when Windows says a file is in use.", "Cerca quali programmi tengono aperto un file o una cartella. Utile quando Windows dice che un file è in uso."),
    HelpHandlesCloseAction => ("Forces a program to release a file. This can cause the program to freeze or lose data.", "Forza la chiusura del collegamento di un programma con un file. Può far bloccare il programma o perdere dati."),
    HelpPaletteFindPort => ("Shows which program is using a network port, a numbered entry point for communication.", "Mostra quale programma sta usando una certa porta di rete, cioè un \"ingresso\" numerato per la comunicazione."),
    HelpFieldImage => ("The location on disk of the executable file (.exe) used to start the program.", "La posizione sul disco del file eseguibile (.exe) da cui è partito il programma."),
    HelpFieldWorkingDirectory => ("The folder where the program reads and saves files unless another location is specified.", "La cartella in cui il programma legge e salva i file se non gli viene indicato altro."),
    HelpFieldSha256 => ("The file's digital fingerprint: a sequence that changes if the file changes. It helps identify the file.", "Impronta digitale del file: una sequenza che cambia se il file cambia. Serve a riconoscerlo con certezza."),
    HelpFieldVirusTotal => ("The VirusTotal check result: how many antivirus programs flag the file as suspicious.", "Risultato del controllo su VirusTotal: quanti antivirus segnalano il file come sospetto."),
    HelpPaneModules => ("The libraries (.dll files) and code files loaded by the program. This helps show what it uses.", "Le librerie (file .dll) e i file di codice che il programma ha caricato. Utile per capire cosa usa."),
    HelpModBase => ("The memory location where the module was loaded. This is mainly useful to software developers.", "La posizione in memoria dove è stato caricato il modulo. Interessa quasi solo a chi sviluppa software."),
    HelpNetProtocol => ("The type of communication used (TCP or UDP). TCP is more reliable; UDP is faster.", "Il tipo di comunicazione usato (TCP o UDP). TCP è più affidabile, UDP è più veloce."),
    HelpNetLocalPort => ("The number identifying the connection's open channel on this PC.", "Numero che identifica il \"canale\" aperto su questo PC per la connessione."),
    HelpNetRemotePort => ("The number identifying the connection's open channel on the other device.", "Numero che identifica il \"canale\" aperto sull'altro dispositivo per la connessione."),
    HelpNetState => ("The connection's current stage, such as listening, established or closing.", "La fase della connessione (ad esempio in ascolto, stabilita, in chiusura)."),
    HelpTcpListen => ("The program is waiting for other computers to connect to it.", "Il programma aspetta che altri computer si colleghino a lui."),
    HelpTcpEstablished => ("The connection is active and data can flow in both directions.", "La connessione è attiva e i dati possono passare nelle due direzioni."),
    HelpTcpCloseWait => ("The other computer has closed the connection, but the program has not yet closed it. If this lasts a long time, there may be a problem.", "L'altro computer ha chiuso la connessione e il programma non l'ha ancora chiusa. Se dura a lungo, può essere un difetto."),
    HelpTcpTimeWait => ("The connection is closed, but Windows keeps it briefly for safety. This is normal and clears on its own.", "La connessione è chiusa ma Windows la tiene un attimo per sicurezza. È normale e passa da sola."),
    HelpSecTemp => ("Legitimate programs rarely start from here. Malware and installers often use this location. Check that you recognize the program.", "I programmi legittimi di rado partono da qui: è un percorso usato spesso da malware o installatori. Verifica che lo conosca."),
    HelpSecAppData => ("AppData contains user program data. Some programs start here, but so can malware. Check that you recognize the program.", "AppData contiene i dati dei programmi dell'utente. Alcuni programmi vi partono, ma anche malware: verifica che lo conosca."),
    HelpSpeed => ("The processor's current speed. It changes automatically, rising when more power is needed and falling to save energy.", "La frequenza attuale del processore. Cambia da sola: sale quando serve potenza, scende per risparmiare energia."),
    HelpMaxSpeed => ("The processor's reference speed, as specified by the manufacturer. It can rise above this under load.", "La frequenza di riferimento del processore, indicata dal produttore. Con carico può salire oltre."),
    HelpLogicalProcessors => ("The processing units Windows sees. Each physical core can count as two thanks to hyper-threading.", "I \"cervelli\" che Windows vede: ogni core fisico può contare per due grazie all'hyper-threading."),
    HelpKernelTime => ("The CPU used by Windows itself, rather than programs. High usage is usually caused by drivers or disks.", "La parte di CPU usata da Windows stesso, non dai programmi. Se è alta, di solito dipende da driver o dischi."),
    HelpPagingFile => ("A file on disk that Windows uses as extra memory when there is not enough RAM. It is much slower than RAM.", "File su disco che Windows usa come memoria extra quando la RAM non basta. È molto più lento della RAM."),
    HelpCommitted => ("Memory Windows has promised to programs, backed by RAM and the paging file, compared with the maximum available.", "La memoria che Windows ha promesso ai programmi (RAM più file di paging) rispetto al massimo possibile."),
    HelpStandby => ("Memory holding previously used data, kept ready to reopen programs quickly. Windows frees it when needed.", "Memoria con dati già usati, tenuta pronta per riaprire in fretta i programmi. Windows la libera quando serve."),
    HelpModified => ("Memory holding changed data that Windows must save to disk before it can reuse the memory.", "Memoria con dati cambiati che Windows deve ancora salvare su disco prima di poterla riutilizzare."),
    HelpPagedPool => ("Memory used by the Windows core and drivers that can be moved to disk. If it keeps growing, there is a problem.", "Memoria usata dal nucleo di Windows e dai driver, che può essere spostata su disco. Se cresce senza fermarsi, è un guasto."),
    HelpNonPagedPool => ("Memory used by Windows and drivers that must stay in RAM. Continuous growth indicates a faulty driver.", "Memoria di Windows e dei driver che deve restare sempre in RAM. Una crescita continua indica un driver difettoso."),
    HelpCompressed => ("Less-used data that Windows compresses to save RAM without writing it to disk.", "Dati poco usati che Windows comprime per risparmiare RAM, senza scriverli su disco."),
    HelpActiveTime => ("The percentage of time the disk is busy. When it is close to 100%, the PC feels slow.", "La percentuale di tempo in cui il disco è occupato. Vicino al 100% il PC risulta lento."),
    HelpLinkSpeed => ("The maximum speed of the connection between the PC and the network, not the actual internet speed.", "La velocità massima della connessione tra il PC e la rete, non quella reale di internet."),
    HelpThroughput => ("How much data is actually being sent and received over the network right now.", "Quanti dati passano davvero in questo momento sulla rete, tra invio e ricezione."),
    HelpDedicatedMemory => ("Memory reserved for the graphics card. Demanding graphics and games can fill it.", "Memoria della scheda video riservata solo a lei. Grafica e giochi pesanti la riempiono."),
    HelpSharedMemory => ("System RAM that the graphics card can borrow. It is slower than dedicated graphics memory.", "Parte della RAM di sistema che la scheda video può prendere in prestito. È più lenta di quella dedicata."),
    HelpEngines => ("Parts of the graphics card that handle different tasks, such as 3D graphics, video and copying data.", "Le parti della scheda video che svolgono compiti diversi: grafica 3D, video, copia dati e altro."),
    HelpAboutPrivateMemory => ("Memory reserved for this program alone, not shared with others. It shows how much memory the program uses.", "La memoria riservata al solo programma, che non condivide con altri. Indica quanto pesa davvero."),
    HelpDiagTimeline => ("A chart of CPU, memory, disk, network and GPU use over the last few minutes. Move the cursor to inspect a specific moment.", "Grafico dell'uso di CPU, memoria, disco, rete e GPU negli ultimi minuti. Scorri il cursore per vedere un momento preciso."),
    HelpDiagLive => ("The cursor is on the latest sample and follows incoming data. Move it back to see what happened earlier.", "Il cursore è sull'ultimo campione e segue i dati in arrivo. Spostalo indietro per vedere cosa è successo prima."),
    HelpDiagGap => ("A period with no data: the app was not recording, perhaps because it was closed or paused. The chart leaves a gap.", "Intervallo senza dati: l'app non stava registrando, ad esempio perché era chiusa o in pausa. Il grafico lascia un vuoto."),
    HelpDiagWhoBar => ("Drag in a file or enter a network port to find out which programs are using it.", "Trascina un file o inserisci una porta di rete per scoprire quali programmi li stanno usando."),
    HelpFindingCommitTitle => ("Memory promised to programs is close to the limit of RAM plus the paging file. Beyond that limit, programs may fail.", "La memoria promessa ai programmi sta per esaurire il limite di RAM più file di paging. Oltre, i programmi falliscono."),
    HelpFindingPagingTitle => ("There is not enough RAM, so Windows moves data to disk and loads it back. This makes the PC much slower.", "La RAM è insufficiente e Windows sposta dati su disco e li ricarica. Il PC rallenta molto."),
    HelpFindingPagefileTitle => ("The disk file used as extra memory is almost full. Programs may freeze or close.", "Il file su disco usato come memoria extra è quasi pieno: i programmi possono bloccarsi o essere chiusi."),
    HelpFindingHandleGrowthTitle => ("The program keeps opening connections to files and resources without closing them. This problem is called a handle leak.", "Il programma apre sempre più collegamenti a file e risorse senza chiuderli: è un difetto detto perdita di handle."),
    HelpFindingMemoryGrowthTitle => ("The program's memory use keeps growing over time, usually because of a memory leak.", "La memoria del programma cresce nel tempo senza fermarsi, di solito per una perdita di memoria (memory leak)."),
    HelpStartupImpact => ("How much CPU and disk the program used in the first minute after signing in to Windows. Measured only for automatic startup.", "Quanta CPU e quanto disco il programma ha usato nel primo minuto dopo l'accesso a Windows. Misurato solo all'avvio automatico."),
    HelpStartupSource => ("Where Windows finds the instruction to start the program: the registry, Startup folder, scheduled task or another location.", "Dove Windows trova l'istruzione di avviare il programma: registro, cartella Esecuzione automatica, attività pianificata e così via."),
    HelpStartupSourceRegistryUser => ("An entry in the Windows registry, the settings database, that applies only to your user account.", "Voce nel registro di Windows, l'archivio delle impostazioni, valida solo per il tuo utente."),
    HelpStartupSourceFolder => ("A special folder: programs or shortcuts placed here start when you sign in to Windows.", "Cartella speciale: i programmi o collegamenti inseriti qui partono all'accesso a Windows."),
    HelpStartupSourceStoreApp => ("An app installed from the Microsoft Store that asks to start with Windows.", "App installata dal Microsoft Store che chiede di avviarsi insieme a Windows."),
    HelpStartupSourceTask => ("An action Windows runs automatically at a set time, such as when you sign in.", "Operazione che Windows esegue in automatico in un momento stabilito, ad esempio all'accesso."),
    HelpStartupSourceService => ("A background program managed by Windows, with no window. You can change it on the Services tab.", "Programma di sfondo gestito da Windows, senza finestra. Si modifica dalla scheda Servizi."),
    HelpStartupDisabledByPolicy => ("A system setting, often set by an administrator, prevents startup. You cannot change it here.", "Un'impostazione di sistema, spesso decisa dall'amministratore, impedisce l'avvio. Non si cambia da qui."),
    HelpStartupImpactNotMeasured => ("Impact is measured only if this app starts with Windows shortly after sign-in. No data has been recorded yet.", "L'impatto si misura solo se questa app si avvia con Windows poco dopo l'accesso. Finora non c'è nessun dato."),
    HelpSvcStartupType => ("When the service starts: automatically at startup, only when needed, or never.", "Quando parte il servizio: sempre all'accensione, solo su richiesta oppure mai."),
    HelpSvcHostProcess => ("The process, often svchost.exe, that hosts the service. Several services can share it.", "Il processo (spesso svchost.exe) che ospita il servizio. Più servizi possono condividerlo."),
    HelpSvcAccount => ("The Windows account used to run the service. It determines the service's permissions for files and the system.", "L'account Windows con cui gira il servizio. Ne determina i permessi su file e sistema."),
    HelpSvcStartAutomaticDelayed => ("Starts automatically a few minutes after the PC starts, to avoid slowing down startup.", "Parte da solo, ma qualche minuto dopo l'accensione, per non rallentare l'avvio."),
    HelpSvcStartAutomaticTrigger => ("Starts automatically when an event occurs, such as a device connecting or the network becoming available.", "Parte da solo quando succede un evento, ad esempio si collega un dispositivo o arriva la rete."),
    HelpSvcStartManualTrigger => ("Does not start automatically with the PC, but Windows starts it when a specific event occurs.", "Non parte da solo all'accensione, ma Windows lo avvia quando succede un evento specifico."),
    HelpSvcStartBoot => ("A driver started first by the Windows loader, before the rest of the system. Do not change this setting.", "Driver che il caricatore di Windows avvia per primo, prima del resto del sistema. Non va modificato."),
    HelpSvcStartSystem => ("A driver loaded by Windows during startup, after Boot drivers. Do not change this setting.", "Driver caricato da Windows durante l'accensione, dopo quelli di tipo Avvio. Non va modificato."),
    HelpSvcDependsOn => ("The services that must be running before this one can work. If you stop them, this service also stops.", "I servizi che devono funzionare prima di questo. Se li fermi, anche questo si ferma."),
    HelpSvcRequiredBy => ("The services that need this one to work. Stopping it stops all of them.", "I servizi che hanno bisogno di questo per funzionare. Fermarlo li ferma tutti."),
    HelpSvcNonMicrosoft => ("Hides Windows services and shows only those added by other programs.", "Nasconde i servizi di Windows e mostra solo quelli aggiunti da altri programmi."),
}

const KEY_COUNT: usize = ENGLISH.len();

/// The strings of one language, indexed by `Key`.
type Table = [&'static str; KEY_COUNT];

/// Builds a language's table from `(key, text)` pairs. A key left out stays empty and
/// falls back to English; the tests name any such key.
const fn table(entries: &[(Key, &'static str)]) -> Table {
    let mut table = [""; KEY_COUNT];
    let mut index = 0;
    while index < entries.len() {
        let (key, text) = entries[index];
        assert!(table[key as usize].is_empty(), "a key is translated twice");
        table[key as usize] = text;
        index += 1;
    }
    table
}

/// The interface languages, picked from the Windows display language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Italian,
    Spanish,
    French,
    German,
    BrazilianPortuguese,
    Russian,
    SimplifiedChinese,
    Japanese,
    Korean,
}

impl Language {
    pub const ALL: [Self; 10] = [
        Self::English,
        Self::Italian,
        Self::Spanish,
        Self::French,
        Self::German,
        Self::BrazilianPortuguese,
        Self::Russian,
        Self::SimplifiedChinese,
        Self::Japanese,
        Self::Korean,
    ];

    pub fn current() -> Self {
        // SAFETY: This function takes no arguments and returns a language identifier.
        Self::from_langid(unsafe { GetUserDefaultUILanguage() })
    }

    /// Maps a Windows language identifier to an interface language: the primary language
    /// decides (any Portuguese gets the Brazilian strings), Traditional Chinese and
    /// languages without a translation get English.
    fn from_langid(id: u16) -> Self {
        let sublanguage = id >> 10;
        match id & 0x03ff {
            0x10 => Self::Italian,
            0x0a => Self::Spanish,
            0x0c => Self::French,
            0x07 => Self::German,
            0x16 => Self::BrazilianPortuguese,
            0x19 => Self::Russian,
            // Neutral (zh-Hans), PRC and Singapore; Taiwan, Hong Kong, Macao and
            // zh-Hant use Traditional characters.
            0x04 if matches!(sublanguage, 0x00 | 0x02 | 0x04) => Self::SimplifiedChinese,
            0x11 => Self::Japanese,
            0x12 => Self::Korean,
            _ => Self::English,
        }
    }

    fn table(self) -> &'static [&'static str] {
        match self {
            Self::English => ENGLISH,
            Self::Italian => ITALIAN,
            Self::Spanish => &es::TABLE,
            Self::French => &fr::TABLE,
            Self::German => &de::TABLE,
            Self::BrazilianPortuguese => &pt_br::TABLE,
            Self::Russian => &ru::TABLE,
            Self::SimplifiedChinese => &zh_hans::TABLE,
            Self::Japanese => &ja::TABLE,
            Self::Korean => &ko::TABLE,
        }
    }

    pub fn get(self, key: Key) -> &'static str {
        match self.table()[key as usize] {
            "" => ENGLISH[key as usize],
            text => text,
        }
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::{ENGLISH, KEY_NAMES, Key, Language};

    #[test]
    fn translations_have_no_question_marks_between_letters() {
        for language in Language::ALL {
            for text in language.table() {
                let chars: Vec<_> = text.chars().collect();
                for window in chars.windows(3) {
                    assert!(
                        !(window[0].is_alphabetic()
                            && window[1] == '?'
                            && window[2].is_alphabetic()),
                        "Question mark between letters in {language:?}: {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_language_translates_every_key() {
        for language in Language::ALL {
            let table = language.table();
            assert_eq!(table.len(), ENGLISH.len());
            let missing: Vec<_> = (0..ENGLISH.len())
                .filter(|&index| table[index].is_empty() && !ENGLISH[index].is_empty())
                .map(|index| KEY_NAMES[index])
                .collect();
            assert!(missing.is_empty(), "{language:?} misses {missing:?}");
        }
    }

    #[test]
    fn strings_have_matching_placeholders() {
        for language in Language::ALL {
            for (english, translated) in ENGLISH.iter().zip(language.table()) {
                let mut remaining = *english;
                while let Some(start) = remaining.find('{') {
                    let Some(end) = remaining[start..].find('}') else {
                        panic!("Unclosed placeholder in {english:?}");
                    };
                    let placeholder = &remaining[start..=start + end];
                    assert!(
                        translated.contains(placeholder),
                        "{placeholder} missing from {language:?} {translated:?} (English: {english:?})"
                    );
                    remaining = &remaining[start + end + 1..];
                }
                for separator in ['\n', '\t'] {
                    assert_eq!(
                        translated.matches(separator).count(),
                        english.matches(separator).count(),
                        "{separator:?} count differs in {language:?} {translated:?} (English: {english:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn help_texts_exist_in_every_language_and_fit() {
        let first = Key::HelpPid as usize;
        let last = Key::HelpSvcNonMicrosoft as usize;
        assert!(last > first);
        for language in Language::ALL {
            for text in &language.table()[first..=last] {
                assert!(!text.is_empty(), "Empty {language:?} help text");
                assert!(
                    text.chars().count() <= 160,
                    "{language:?} help text longer than 160 characters: {text:?}"
                );
            }
        }
        assert_eq!(
            Language::Italian.get(Key::HelpPid).chars().next(),
            Some('N')
        );
    }

    #[test]
    fn windows_language_ids_pick_the_interface_language() {
        let cases = [
            (0x0409, Language::English),
            (0x0809, Language::English),
            (0x0410, Language::Italian),
            (0x0810, Language::Italian),
            (0x0c0a, Language::Spanish),
            (0x080a, Language::Spanish),
            (0x040c, Language::French),
            (0x0c0c, Language::French),
            (0x0407, Language::German),
            (0x0807, Language::German),
            (0x0416, Language::BrazilianPortuguese),
            (0x0816, Language::BrazilianPortuguese),
            (0x0419, Language::Russian),
            (0x0804, Language::SimplifiedChinese),
            (0x1004, Language::SimplifiedChinese),
            (0x0004, Language::SimplifiedChinese),
            (0x0404, Language::English),
            (0x0c04, Language::English),
            (0x1404, Language::English),
            (0x7c04, Language::English),
            (0x0411, Language::Japanese),
            (0x0412, Language::Korean),
            (0x0413, Language::English),
            (0x041f, Language::English),
        ];
        for (id, language) in cases {
            assert_eq!(Language::from_langid(id), language, "language id {id:#06x}");
        }
    }

    #[test]
    fn update_error_broken_text_matches_spec() {
        assert_eq!(
            Language::English.get(Key::UpdateErrorBroken),
            "The program file could not be replaced or restored. Download RustTaskManager again from the release page."
        );
        assert_eq!(
            Language::Italian.get(Key::UpdateErrorBroken),
            "Non è stato possibile sostituire né ripristinare il file del programma. Scarica di nuovo RustTaskManager dalla pagina della release."
        );
    }
}
