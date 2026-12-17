# Installazione, schermata Impostazioni, tema scuro e spiegazioni tecniche: design

Data: 2026-12-17. Stato: in attesa di approvazione.

## Intento

RustTaskManager oggi è un singolo `rtm.exe` portatile, distribuito in uno zip. Per comportarsi come un programma vero deve fare quattro cose:

- installarsi da solo, senza copie a mano, nella cartella da cui può sostituire il Task Manager di Windows (Ctrl+Shift+Esc), comparire nel menu Start e disinstallarsi da "App installate";
- offrire una vera schermata Impostazioni, facile da capire e nello stile "vetro" attuale, al posto delle opzioni sparse nel menu "⋯" e nella palette Ctrl+K;
- permettere di scegliere il tema (Sistema, Chiaro o Scuro). Oggi segue soltanto Windows;
- spiegare in breve le cose tecniche, nelle Impostazioni e nelle schede, a chi non è un utente esperto.

## Obiettivi

1. **Installazione dallo stesso exe.** Al primo avvio fuori da Program Files l'app propone di installarsi, con una sola conferma UAC.
2. **Sostituzione del Task Manager.** Si sceglie durante l'installazione oppure, in qualsiasi momento, dalle Impostazioni.
3. **Pagina Impostazioni** dentro la finestra principale, con sezioni, interruttori e selettori a segmenti. Le modifiche valgono subito.
4. **Selettore del tema** Sistema / Chiaro / Scuro. Il predefinito è Sistema e il cambio è immediato, senza riavvio.
5. **Spiegazioni brevi** per i termini tecnici, nelle Impostazioni e nelle schede.

## Non obiettivi

- Aggiornamento automatico con download. L'app continua solo a controllare se c'è una nuova versione. Per aggiornare si scarica il nuovo zip e lo si esegue, e la scheda d'installazione propone "Aggiorna installazione".
- Installer separato (MSI, Setup.exe) e modifica dei manifest winget (`packaging/winget`). Restano zip e portable.
- Firma del codice, Mica o Acrylic, selettore della lingua (la lingua continua a seguire Windows).

## Anti-obiettivi

Il lavoro è fallito, anche se funziona, se:

- installa o sostituisce il Task Manager senza consenso esplicito. Per il piano la scelta "va proposta, mai imposta, e deve essere annullabile";
- rompe l'uso portatile: lo zip eseguito da qualsiasi cartella deve continuare a funzionare come oggi, installazione esclusa;
- peggiora le regole di prestazione di `docs/ui-design.md` ("idle non disegna nulla", budget di 4 ms per frame) o porta l'exe sopra i 3 MB;
- nel tema scuro il testo sul vetro scende sotto il contrasto 4.5:1;
- le spiegazioni sono lunghe o in gergo. Devono servire a chi non sa cosa sia un "handle".

## Vincoli già presenti nel codice

- `integration/ifeo.rs::validate_exe_path` accetta solo exe sotto Program Files su un disco fisso, per motivi di sicurezza. Il vincolo resta: l'installazione serve proprio a soddisfarlo.
- Le operazioni che richiedono l'amministratore passano da un helper elevato `rtm.exe --<azione>` avviato con ShellExecuteEx `runas` (modello: `--ifeo on|off`, `args.rs`). Le nuove azioni seguono lo stesso modello.
- Le impostazioni stanno in `%APPDATA%\RustTaskManager\settings.ini` (`settings.rs`, scrittura atomica). I campi nuovi si aggiungono lì, con valori predefiniti se mancano.
- La UI è disegnata in software (GDI DIB + DirectWrite, `gfx.rs`, `gfx/glass.rs`), senza toolkit. I widget nuovi vanno disegnati con lo stesso sistema.
- Il tema è centralizzato in `theme.rs` (`Theme::new(dark, accent)`, `Theme::current()`), che si aggiorna su `WM_SETTINGCHANGE` tramite `App::on_setting_change`.
- Accessibilità: ogni pagina deve comparire nell'albero UIA (`src/uia/`, `sync_uia` in `app.rs`), che va verificato con `examples/uia_verify.rs`.
- Testi in `strings.rs`, in italiano e in inglese.

## Approcci considerati

**Installazione**
- A. *(scelto)* **Lo stesso exe si installa da solo.** Non serve nuovo tooling di build, il prodotto resta un exe solo e si riusa il modello dell'helper elevato già presente. Contro: copia, collegamento e voce di disinstallazione vanno scritti a mano.
- B. Installer separato (WiX/MSI o Inno Setup) prodotto dalla pipeline di release. È lo standard per i programmi tradizionali, ma aggiunge un toolchain alla CI, fa uscire due file per release e duplica la logica IFEO.
- C. Solo documentazione ("copia in Program Files"). Scartato: è esattamente ciò che l'utente vuole evitare.

**Impostazioni**
- A. *(scelto)* **Pagina intera nella finestra principale.** Riusa il sistema `View`, il disegno a vetro e l'albero UIA.
- B. Finestra separata. Richiede un secondo ciclo di disegno, tema e UIA, ed è più lavoro per lo stesso risultato.
- C. Finestra di dialogo nativa (property sheet). Scartata: non può avere lo stile vetro.

**Spiegazioni**
- A. *(scelto)* **Doppio livello.** Nelle Impostazioni c'è una descrizione breve sempre visibile sotto ogni voce, come nelle Impostazioni di Windows 11. Nelle schede c'è un tooltip a vetro sui termini tecnici.
- B. Una pagina "Aiuto" unica. Scartata: nessuno la apre nel momento in cui serve.
- C. Solo tooltip ovunque. Scartata per le Impostazioni, dove la spiegazione serve per decidere e quindi deve essere visibile senza cercarla.

## Design

### 1. Installazione

**Destinazione.** `%ProgramFiles%\RustTaskManager\rtm.exe`, per tutta la macchina, perché è la condizione richiesta da IFEO.

**Quando si propone.** All'avvio, se l'exe in esecuzione non è quello installato, l'app non è stata avviata da IFEO e non è in modalità `--tray`:
- se nessuna copia è installata, oppure quella installata è più vecchia, compare in alto nella pagina corrente una **scheda a vetro**: "Installa RustTaskManager" (o "Aggiorna installazione") con tre caselle:
  - "Sostituisci il Task Manager di Windows (Ctrl+Shift+Esc)", spenta di default;
  - "Avvia con Windows", spenta di default;
  - "Collegamento nel menu Start", accesa di default;
- pulsanti: **Installa** e **Non ora**. "Non ora" salva `install_prompt_dismissed = <versione>` e la scheda non riappare per quella versione. L'installazione resta sempre disponibile dalle Impostazioni;
- se la copia installata ha la stessa versione o una più nuova, la scheda non compare.

**Cosa fa "Installa".**
1. Il processo normale avvia l'helper elevato `rtm.exe --install [--replace-tm] [--start-menu]` e aspetta il risultato, con lo stesso timeout di 60 s di IFEO.
2. L'helper elevato:
   - crea la cartella;
   - copia l'exe in modo atomico (copia in un file temporaneo nella cartella di destinazione, poi rinomina). Se la copia installata è in esecuzione (succede spesso, per esempio nell'area di notifica con "Avvia con Windows"), si usa la **rinomina a lato**: `rtm.exe` diventa `rtm.old.exe`, che Windows permette di rinominare anche mentre è in esecuzione, e il nuovo exe prende il suo posto. `rtm.old.exe` viene cancellato al riavvio: l'helper elevato lo programma con `MoveFileExW(DELAY_UNTIL_REBOOT)`, perché una copia non elevata non può cancellare file in Program Files. *(Scelta del designer.)*
   - se richiesto, crea il collegamento in `%ProgramData%\Microsoft\Windows\Start Menu\Programs\RustTaskManager.lnk` (IShellLink);
   - scrive la voce di disinstallazione `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\RustTaskManager`: DisplayName, DisplayVersion, Publisher, DisplayIcon, InstallLocation, `UninstallString = "<dest>\rtm.exe" --uninstall`, EstimatedSize, NoModify=1, NoRepair=1;
   - se richiesto, imposta IFEO sul percorso **installato**, riusando `ifeo.rs`, con `force` se c'era un valore vecchio che punta a un nostro exe inesistente.
3. Di nuovo nel processo normale, perché HKCU deve essere quello dell'utente e non dell'amministratore: se "Avvia con Windows" è spuntato, scrive la chiave Run con il percorso installato (`autostart.rs`).
4. Se una copia installata vecchia era in esecuzione, le chiede di chiudersi in modo ordinato. Il meccanismo è quello di `single_instance.rs` (finestra peer più messaggio), con un messaggio nuovo di "chiusura per aggiornamento". *(Scelta del designer.)*
5. Avvia la copia installata **non elevata** e chiude se stesso. Se la copia vecchia era nell'area di notifica, quella nuova riparte con `--tray`. Le impostazioni sono già condivise, perché stanno in `%APPDATA%`.

**Versione installata.** Fa fede la risorsa VERSIONINFO dell'exe installato, letta con `GetFileVersionInfoW`; `rtm-core/src/details/version.rs` sa già leggerla. Oggi `rtm.exe` non ha questa risorsa: va aggiunta in `crates/rtm/build.rs` partendo dalla versione di `Cargo.toml`, insieme all'icona se manca. La risorsa serve anche come `DisplayIcon` in "App installate" e nelle Proprietà di Esplora file. Il confronto è semver. `DisplayVersion` nel registro è solo informativo. *(Scelta del designer.)*

**"Non avviato da IFEO".** `args.rs` ha già `via_ifeo`. In più, avviato da IFEO l'exe è per forza quello installato, quindi la condizione "non è l'exe installato" basta da sola.

**Percorso usato dalle opzioni di integrazione.** Quando esiste una copia installata, "Avvia con Windows", "Sostituisci Task Manager" e "Ripara" scrivono sempre il percorso **installato**, anche se in quel momento si sta usando uno zip portatile. La proprietà di un valore esistente (`ownership_of` in `autostart.rs`, `compare_debugger_value` in `ifeo.rs`) si giudica rispetto al percorso installato oppure all'exe corrente. Se l'app non è installata, i due interruttori sono disattivati e la descrizione rimanda a "Installa", perché il validatore di sicurezza rifiuterebbe comunque un percorso fuori da Program Files. *(Scelta del designer.)*

Se l'UAC viene annullato non cambia nulla: la scheda resta e mostra un messaggio breve.

**Disinstallazione** (`--uninstall`, da "App installate" o dalle Impostazioni):
- chiede conferma, poi si eleva. Se l'UAC viene annullato non si tocca nulla: le modifiche a HKCU avvengono solo dopo che l'helper elevato ha finito con successo *(scelta del designer)*;
- toglie IFEO se punta a noi, il collegamento e la voce di disinstallazione;
- nel processo non elevato toglie la chiave Run;
- l'exe in esecuzione non può cancellarsi da solo. Lo fa un comando ritardato (`cmd /c` con breve attesa, poi `rmdir`), avviato staccato **dall'helper elevato**, perché la cartella è in Program Files. Il ripiego è `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)`;
- le impostazioni in `%APPDATA%` restano, come d'uso su Windows.

**Percorso rotto.** Se IFEO punta a un nostro `rtm.exe` che non esiste più, in Impostazioni → Integrazione compare un avviso "Ctrl+Shift+Esc punta a un file che non esiste più" con il pulsante **Ripara**, che reimposta IFEO sul percorso installato.

### 2. Pagina Impostazioni

**Apertura:**
- pulsante a ingranaggio nella capsula in alto a destra (chrome);
- scorciatoia Ctrl+,;
- voce "Impostazioni…" in cima al menu "⋯";
- voce nella palette Ctrl+K.

Le voci attuali del menu "⋯" restano tutte, per chi le usa già.

**Implementazione nel codice.** Si aggiunge `Tab::Settings`, che però non compare nella capsula delle schede, è escluso dal ciclo Ctrl+Tab e non viene ripristinato all'avvio. In alto a sinistra c'è un pulsante "← Indietro"; anche Esc torna alla scheda precedente.

**Layout.** Colonna di navigazione a sinistra, con le sezioni, e contenuto a destra in schede (card) che scorrono. Sotto una larghezza minima la navigazione va sopra come riga di capsule; la soglia la decide chi costruisce.

```
┌──────────────────────────────────────────────────────────────┐
│ ← Indietro   Impostazioni                                    │
├──────────────┬───────────────────────────────────────────────┤
│ ● Generale   │ ┌ Aspetto ──────────────────────────────────┐ │
│   Aspetto    │ │ Tema           [Sistema│Chiaro│Scuro]     │ │
│   Windows    │ │ Segue le impostazioni di Windows.         │ │
│   Monitorag. │ └───────────────────────────────────────────┘ │
│   Privacy    │ ┌ Integrazione con Windows ─────────────────┐ │
│   Info       │ │ Sostituisci Task Manager          [ ●━ ]  │ │
│              │ │ Ctrl+Shift+Esc aprirà RustTaskManager.    │ │
│              │ └───────────────────────────────────────────┘ │
└──────────────┴───────────────────────────────────────────────┘
```

**Sezioni e voci.** Ogni voce ha un titolo e una descrizione di una riga.

- **Generale**
  - Frequenza di aggiornamento: segmenti 0,5 s / 1 s / 2 s / 5 s / In pausa.
  - Chiedi conferma prima di terminare un processo: è l'inverso di `skip_end_task_confirmation`.
  - Sempre in primo piano.
  - Modalità compatta.
  - Riduci nell'area di notifica.
  - CPU come percentuale di un core (`cpu_per_core`).
- **Aspetto**
  - Tema: segmenti Sistema / Chiaro / Scuro. Sotto, una riga dice quale tema è attivo quando si sceglie Sistema.
  - Riga informativa: il colore d'accento segue Windows.
- **Integrazione con Windows**
  - Scheda di stato dell'installazione: "Installato in …" oppure "Non installato", più gli avvisi di percorso rotto. Pulsanti Installa / Aggiorna / Ripara / Disinstalla, secondo lo stato.
  - Sostituisci il Task Manager di Windows (interruttore). Se l'app non è installata è disattivato e la descrizione rimanda a "Installa".
  - Avvia con Windows (interruttore).
- **Monitoraggio**
  - Registra in background (`record_in_background`).
  - Regole persistenti: pulsante "Gestisci regole…", che apre la finestra esistente.
- **Privacy e rete**
  - Controlla gli aggiornamenti (interruttore) e il pulsante "Controlla ora".
  - VirusTotal: stato "Chiave salvata" / "Nessuna chiave" e il pulsante "Configura…", che apre il dialogo esistente.
- **Informazioni**: versione, licenze, link al repository. Riusa i contenuti di `about.rs`.

**Comportamento:**
- ogni modifica si applica e si salva subito, senza un pulsante Salva;
- se un interruttore richiede UAC e l'utente lo annulla, l'interruttore torna com'era;
- lo stato degli interruttori legati al registro (IFEO, autostart) si rilegge dal registro ogni volta che la pagina si apre, non dal file INI.

**Widget nuovi** in `gfx/glass.rs`, nello stile esistente (raggio 8, testo con contrasto garantito):
- **Interruttore**: pillola di circa 40×20 DIP con il pomello. È del colore d'accento quando è acceso. L'animazione dura circa 120 ms e si disattiva con la riduzione delle animazioni.
- **Riga di impostazione**: titolo, descrizione secondaria e controllo allineato a destra.
- **Navigazione a sinistra**: voci con evidenziazione a lente, come le schede.
- I selettori a segmenti riusano `segmented`.

**Tastiera e accessibilità:**
- Tab / Shift+Tab si spostano tra i controlli, Spazio o Invio attivano, le frecce cambiano segmento, Su/Giù si muovono nella navigazione;
- l'anello di fuoco esistente si usa senza modifiche;
- nell'albero UIA:
  - gli interruttori hanno il pattern Toggle;
  - i segmenti sono RadioButton con Selection;
  - la navigazione è List/ListItem;
  - ogni controllo ha `Name` = titolo e `HelpText` = descrizione;
- `uia_verify.rs` va esteso per controllare la pagina.

### 3. Tema

- Campo nuovo `theme = system | light | dark` in `settings.ini`, con predefinito `system`.
- `Theme::current()` usa questo campo al posto del rilevamento automatico quando il valore non è `system`.
- Ordine di precedenza: alto contrasto di Windows, poi la variabile d'ambiente `RTM_THEME` (resta per i test), poi l'impostazione, poi il tema di Windows.
- Il cambio dal selettore usa lo stesso percorso di `on_setting_change`: tema, barra del titolo, cache del vetro, colori degli EDIT nativi e repaint. Così tutto si aggiorna subito.
- I colori fissi fuori da `theme.rs` (circa 34 in `gfx/glass.rs` e alcuni in `chrome.rs`, `gfx.rs` e `window.rs`) vanno controllati in entrambi i temi e portati nel `Theme` dove nel tema scuro si vedono male.
- I dialoghi propri (`vt_ui.rs`, `run_task.rs`) seguono già il tema tramite `apply_title_bar`; va controllato che leggano il tema scelto e non quello di Windows.
- L'icona nella barra delle applicazioni segue il colore della taskbar (`SystemUsesLightTheme`), non il tema dell'app.

### 4. Spiegazioni dei termini tecnici

**Criterio.** Va spiegato un termine che un utente medio non conosce: set di lavoro, byte privati, handle, commit, memoria paginata, pool non di paging, ETW, IFEO, firma digitale, hash, PID, tipo di avvio del servizio, impatto all'avvio, e simili. I termini ovvi (Nome, CPU %, Memoria) non hanno spiegazione.

**Stile:**
- 1–2 frasi, al massimo circa 160 caratteri;
- dice cos'è e quando conta. Esempio: *"Handle: quanti oggetti di Windows (file, chiavi, finestre) il processo tiene aperti. Un numero che cresce sempre può indicare un problema."*;
- testi scritti in italiano e tradotti in inglese con Codex, come previsto dalle regole del progetto, in `strings.rs`.

**Dove e come:**
- **Impostazioni:** la descrizione sotto ogni voce è sempre visibile. Per le voci tecniche (Sostituisci Task Manager, Registra in background, CPU come % di un core, VirusTotal) la descrizione è la spiegazione stessa.
- **Intestazioni di colonna** (Processi, Avvio, Servizi): tooltip al passaggio del mouse, senza icone, perché le intestazioni sono strette.
- **Etichette nelle schede** (Prestazioni, Diagnosi, Dettagli): un piccolo **ⓘ** accanto all'etichetta, con lo stesso tooltip.
- **Tooltip:**
  - disegnato a vetro, larghezza massima circa 320 DIP, termine in grassetto più il testo;
  - compare dopo circa 500 ms di hover. Da tastiera non si usa il fuoco sulla ⓘ: chi usa l'Assistente vocale riceve lo stesso testo come `HelpText` *(modifica decisa durante il piano)*;
  - sparisce quando il mouse esce, con lo scorrimento o con un tasto;
  - usa un solo timer, quindi nessun ridisegno quando l'app è inattiva.
- **UIA:** lo stesso testo va in `HelpText` dell'intestazione o dell'etichetta, così lo legge anche l'Assistente vocale.

**Inventario.** Chi costruisce compila l'elenco completo dei termini da spiegare, scheda per scheda, con i testi in italiano, e lo mette nel piano per la revisione prima di implementare i tooltip.

### 5. Documentazione

- README, sezione "Installazione": installazione dall'exe, disinstallazione, uso portatile ancora possibile.
- CHANGELOG.
- `docs/ui-design.md`: interruttore, tooltip, pagina Impostazioni, selettore del tema.

## Lasciato a chi costruisce

- Soglia di larghezza per la navigazione compatta, dimensioni esatte dei widget e curve delle animazioni, purché coerenti con `docs/ui-design.md`.
- Struttura dei moduli: per esempio `integration/install.rs`, `views/settings.rs`, `gfx/glass.rs` per i widget.
- Meccanismo esatto della cancellazione ritardata, purché la cartella sparisca senza riavvio quando possibile.
- Ordine delle voci dentro le sezioni.

## Verifica attesa

- Test unitari: lettura e scrittura dei campi nuovi in `settings.ini`, precedenza del tema, confronto delle versioni per "Aggiorna installazione", formattazione della voce di disinstallazione, valori di IFEO e Run sul percorso installato.
- `--install` e `--uninstall` con `--dry-run`, come già succede per `--ifeo`.
- Prova dal vivo su questo PC: installazione, Ctrl+Shift+Esc, disinstallazione da "App installate", pulizia della cartella.
- `uia_verify` esteso alla pagina Impostazioni.
- Benchmark del frame budget invariato (`docs/bench.md`).
- Contrasto: test unitari sulle coppie di colori del `Theme` (testo, testo secondario e accento su superficie e sfondo), in entrambi i temi, con soglia 4.5:1. `Color::contrast` esiste già. Per il vetro si assume come caso peggiore lo sfondo pieno del tema. In più, controllo visivo con screenshot dal vivo nei due temi. *(Scelta del designer.)*
- Dimensione: oggi `rtm.exe` pesa circa 2,2 MB, quindi restano circa 0,8 MB sotto il tetto di 3 MB. Va misurato alla fine; non serve togliere funzioni.
