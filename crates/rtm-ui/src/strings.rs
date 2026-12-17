use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

macro_rules! strings {
    ($($key:ident => ($english:literal, $italian:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub enum Key { $($key),+ }
        const ENGLISH: &[&str] = &[$($english),+];
        const ITALIAN: &[&str] = &[$($italian),+];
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
    UpdateNone => ("No update available", "Nessun aggiornamento disponibile"),
    UpdateUnavailable => ("Update information not available", "Informazioni sugli aggiornamenti non disponibili"),
    UiaPaneTabs => ("Details tabs", "Schede dettagli"),
    UpdateFailed => ("Update check failed: {error}", "Verifica aggiornamenti non riuscita: {error}"),
    // Review fixes
    SvcNotRestarted => ("The service restarted, but these dependent services could not be started again:", "Il servizio è stato riavviato, ma non è stato possibile riavviare questi servizi dipendenti:"),
    VtRemoveFailed => ("Could not remove the key: {error}", "Impossibile rimuovere la chiave: {error}"),
    StartWithWindowsReplace => ("Replace the existing startup entry?", "Sostituire l'elemento di avvio esistente?"),
    StartWithWindowsReplaceBody => ("A startup entry named RustTaskManager already exists and starts something else:\n{command}\nReplace it with RustTaskManager?", "Esiste già un elemento di avvio denominato RustTaskManager che avvia un altro programma:\n{command}\nSostituirlo con RustTaskManager?"),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Italian,
}

impl Language {
    pub fn current() -> Self {
        // SAFETY: This function takes no arguments and returns a language identifier.
        let id = unsafe { GetUserDefaultUILanguage() };
        if id & 0x03ff == 0x10 {
            Self::Italian
        } else {
            Self::English
        }
    }

    pub fn get(self, key: Key) -> &'static str {
        let table = match self {
            Self::English => ENGLISH,
            Self::Italian => ITALIAN,
        };
        table[key as usize]
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::{ENGLISH, ITALIAN};

    #[test]
    fn italian_strings_have_no_question_marks_between_letters() {
        for italian in ITALIAN {
            let chars: Vec<_> = italian.chars().collect();
            for window in chars.windows(3) {
                assert!(
                    !(window[0].is_alphabetic() && window[1] == '?' && window[2].is_alphabetic()),
                    "Question mark between letters in {italian:?}"
                );
            }
        }
    }

    #[test]
    fn strings_have_matching_placeholders() {
        assert_eq!(ENGLISH.len(), ITALIAN.len());
        for (english, italian) in ENGLISH.iter().zip(ITALIAN) {
            let mut remaining = *english;
            while let Some(start) = remaining.find('{') {
                let Some(end) = remaining[start..].find('}') else {
                    panic!("Unclosed placeholder in {english:?}");
                };
                let placeholder = &remaining[start..=start + end];
                assert!(
                    italian.contains(placeholder),
                    "{placeholder} missing from {italian:?} (English: {english:?})"
                );
                remaining = &remaining[start + end + 1..];
            }
        }
    }
}
