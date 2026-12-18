# Aggiornamento con un clic

## Scopo

Oggi l'app avvisa che c'è una versione nuova e apre la pagina della release: l'utente deve scaricare l'exe e reinstallarlo a mano. L'obiettivo è che l'aggiornamento si installi con un clic sull'avviso e una conferma UAC, senza passare dal browser.

## Obiettivi

- Quando c'è una versione nuova, l'utente lo vede anche se la finestra è chiusa e l'app è solo nell'area di notifica.
- Un clic sull'avviso installa l'aggiornamento: download, verifica, sostituzione dell'exe, riavvio dell'app.
- Dopo il riavvio l'app conferma "Aggiornato alla versione X".

## Non obiettivi

- Installazione silenziosa senza UAC (operazione pianificata o servizio). Scartata dall'utente: un componente con privilegi di amministratore che si aggiorna da solo è un rischio troppo grande con exe non firmati.
- Aggiornamento delle copie portatili: continuano ad aprire la pagina della release.
- "Salta questa versione", canali beta, ritorno alla versione precedente.

## Anti-obiettivi

- Nulla viene scaricato senza un clic dell'utente: la promessa sulla privacy cambia il meno possibile.
- Se l'UAC viene annullato o qualcosa fallisce, l'installazione esistente resta intatta e funzionante.
- Il processo elevato non si fida di file in cartelle scrivibili dall'utente.

## Vincoli

- L'app installata deve stare in `%ProgramFiles%\RustTaskManager`: lo richiede la sostituzione del Task Manager (IFEO). Sostituire l'exe richiede quindi l'amministratore.
- Exe non firmati: l'integrità si basa sull'account GitHub, su HTTPS e sull'impronta SHA-256 che GitHub pubblica per ogni file della release (campo `digest` degli asset).
- Nessuna dipendenza esterna: HTTP via WinHTTP (`rtm-core/src/net.rs`), JSON con il parser interno.
- Nuovi testi dell'interfaccia in tutte le lingue (`strings.rs` e `strings/*.rs`); le traduzioni le fa Codex.
- La prova dell'annullamento dell'UAC la fa l'utente (i processi avviati da Claude sono già elevati).

## Approcci

- **A. (scelto) Conferma UAC a ogni aggiornamento.** Il controllo resta quello di oggi; il clic sull'avviso avvia l'helper elevato già usato per l'installazione, che scarica, verifica e sostituisce l'exe. Pro: riusa il modello esistente, nessun componente privilegiato permanente. Contro: serve un clic e un sì all'UAC.
- B. Operazione pianificata elevata registrata all'installazione, che aggiorna senza UAC. Scartato dall'utente: troppo rischioso.
- C. Servizio di Windows. Scartato: più pesante di B senza vantaggi.
- D. Installazione all'uscita come in Lanterna. Scartato: l'app vive nell'area di notifica e si chiude quasi solo allo spegnimento, quando l'UAC non può comparire.

## Comportamento

**Dove compare l'avviso.** Solo nella copia installata e solo se "Controlla aggiornamenti" è attivo:

1. Notifica dell'area di notifica (fumetto di Windows) quando il controllo trova una versione nuova: "È disponibile RustTaskManager X. Fai clic per aggiornare." Compare una volta per versione.
2. Barra di stato, come oggi, con il nuovo testo "Versione X disponibile: fai clic per aggiornare".
3. Impostazioni, sezione aggiornamenti: pulsante "Installa la versione X" e un collegamento "Novità" che apre la pagina della release.

Nelle copie portatili gli avvisi restano quelli di oggi (aprono la pagina della release).

**Cosa succede al clic.**

1. Il processo normale avvia l'helper elevato (`rtm.exe --update-elevated <versione>`), con la conferma UAC, e aspetta il risultato.
2. L'helper elevato rilegge la release da GitHub, sceglie l'exe per l'architettura giusta, lo scarica in una cartella accessibile solo agli amministratori, ne controlla dimensione massima, indirizzo (solo `github.com/Franz-89/RustTaskManager/releases/download/`) e impronta SHA-256. Poi rinomina l'exe in esecuzione in `rtm.old.exe`, lo stesso nome che usa già l'installazione (Windows lo consente anche mentre gira) e mette il nuovo al suo posto. Se un passaggio fallisce, ripristina il vecchio exe.
3. Di nuovo nel processo normale: se l'helper ha finito con successo, avvia il nuovo exe non elevato (con `--tray` se l'app era solo nell'area di notifica) e si chiude.
4. Il nuovo exe, all'avvio, mostra "Aggiornato alla versione X". `rtm.old.exe` lo elimina l'helper elevato, al riavvio di Windows e all'inizio dell'aggiornamento successivo: il processo non elevato non può cancellare file in Program Files.

Durante il download l'avviso mostra "Aggiornamento in corso…". Se l'UAC viene annullato non succede nulla e l'avviso resta. In caso di errore l'avviso mostra il motivo e offre di aprire la pagina della release.

**Release.** Oltre agli zip, la pipeline pubblica anche gli exe singoli (`RustTaskManager-<versione>-x64.exe`, `-arm64.exe`), così l'helper non deve estrarre uno zip.

**Documentazione.** README, CHANGELOG e `docs/release.md` non dicono più "non scarica mai nulla" ma "scarica solo quando fai clic su Aggiorna".

## Scelte del designer

- Il download avviene al clic e lo fa l'helper elevato, non il processo normale in anticipo: nulla viene scaricato senza consenso e il file non passa mai da una cartella scrivibile dall'utente.
- Il fumetto compare una sola volta per versione; la barra di stato e le Impostazioni restano finché non si aggiorna.
- Si pubblica l'exe singolo invece di estrarre lo zip.
- Il riavvio dopo l'aggiornamento è automatico.

## Lasciato al builder

- Come l'helper sceglie e prepara la cartella temporanea protetta.
- Il messaggio usato dalla notifica nell'area di notifica (`Shell_NotifyIcon` con `NIF_INFO`) e la gestione del clic.
- Dove memorizzare "fumetto già mostrato per la versione X" (`settings.ini`, sezione `[updates]`).
