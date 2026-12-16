# Misure

Confronto tra RustTaskManager (`rtm.exe`, build release) e Gestione attività di Windows (`Taskmgr.exe`), misurati con lo stesso strumento (`cargo xtask bench`). Le cifre qui sotto sono quelle del 16/12/2026; per rifarle vedi in fondo.

## Metodo

- **Macchina**: AMD Ryzen 5 3600 (6 core, 12 processori logici), 32 GB di RAM, Windows 10 22H2 (build 19045.6466). Il computer era acceso e in uso durante le misure, quindi i valori hanno un po' di rumore; il terminale era con privilegi di amministratore.
- **Avvii**: 5 avvii a caldo (i file sono già in cache; un avvio a freddo richiede un riavvio del computer). Ogni avvio usa `ShellExecuteExW` e misura il tempo fino alla prima finestra visibile di primo livello del processo avviato (ricerca con `EnumWindows` ogni millisecondo, orologio `QueryPerformanceCounter`). Tra un avvio e l'altro il processo viene chiuso con `WM_CLOSE`.
- **Risorse**: sull'ultimo avvio, 10 secondi di riscaldamento (riportati a parte) e poi 60 secondi di campionamento, uno al secondo. Memoria privata (`PrivateUsage`) e set di lavoro (`WorkingSetSize`) da `GetProcessMemoryInfo`; CPU dalla differenza di `GetProcessTimes` (tempo kernel e utente), divisa per i processori logici, quindi 100% è tutta la macchina. Si riportano la media e il picco.
- **Impostazioni**: `rtm.exe` parte con un `%APPDATA%` temporaneo e vuoto (le impostazioni salvate, per esempio la scheda aperta, cambierebbero la memoria di vari MB); la scheda iniziale si sceglie con `--tab`. Per `Taskmgr.exe` non si cambia nulla: si apre sulla scheda predefinita (Processi).
- **Comandi**:
  - `cargo xtask bench --runs 5 --secs 60 --warmup 10 --tab processes`
  - `cargo xtask bench --runs 5 --secs 60 --warmup 10 --tab performance`
  - `cargo xtask bench --taskmgr --runs 5 --secs 60 --warmup 10`
  - `cargo xtask stress --secs 20 --cpu --memory`

## Risultati: RustTaskManager e Gestione attività

Entrambi sulla scheda `Processi`, a riposo, con la velocità di aggiornamento predefinita (1 s).

| Misura | RustTaskManager | Gestione attività |
| --- | ---: | ---: |
| Tempo fino alla finestra visibile (mediana) | 26,6 ms | 42,4 ms |
| Tempo fino alla finestra visibile (min / max) | 23,8 / 60,3 ms | 41,2 / 130,9 ms |
| Memoria privata (media / picco) | 8,92 / 9,11 MiB | 40,72 / 40,80 MiB |
| Set di lavoro (media / picco) | 23,93 / 24,05 MiB | 66,25 / 66,34 MiB |
| CPU media (normalizzata sulla macchina) | 0,148% | 0,252% |
| CPU di picco | 0,260% | 0,521% |
| CPU nei 10 s di riscaldamento (media / picco) | 0,221% / 1,042% | 2,070% / 8,072% |
| Dimensione dell'eseguibile | 2,19 MiB (2.295.296 byte) | 1,29 MiB (1.356.296 byte) |

Note:

- RustTaskManager usa circa il 22% della memoria privata di Gestione attività e si avvia più in fretta, ma l'eseguibile è più grande (2,19 MiB contro 1,29 MiB): il confronto riguarda solo il file `.exe`.
- Questa serie include il restyle con effetto vetro della fase 7; la memoria privata è scesa soprattutto perché la scheda Processi ora disegna le righe a bande.
- Il tempo fino alla finestra visibile è la prima finestra mostrata, non il momento in cui l'elenco dei processi è completo.

### Altre schede di RustTaskManager

Stessa misura con `--tab performance` (grafici in tempo reale):

| Misura | Scheda Prestazioni |
| --- | ---: |
| Tempo fino alla finestra visibile (mediana, min / max) | 24,6 ms (22,9 / 66,9 ms) |
| Memoria privata (media / picco) | 13,83 / 13,98 MiB |
| Set di lavoro (media / picco) | 28,95 / 29,01 MiB |
| CPU media / di picco | 0,130% / 0,260% |

## Test di carico

`cargo xtask stress --secs 20 --cpu --memory`: avvia `rtm.exe`, genera per 20 secondi un carico di CPU (un thread occupato per ogni processore logico) e di memoria (blocchi da 256 MB, finché la memoria fisica in uso resta sotto il 90% e il carico resta almeno 2 GB sotto il totale), e ogni 100 ms misura il tempo di risposta della finestra con `SendMessageTimeoutW(WM_NULL)`.

| Fase | Campioni | p50 | p95 | p99 | Max | Timeout | CPU di rtm (media / picco) | Memoria privata (picco) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Prima del carico | 50 | 0,0 ms | 0,3 ms | 35,9 ms | 35,9 ms | 0 | 0,4% / 1,0% | 8,46 MiB |
| Sotto carico | 200 | 0,1 ms | 0,7 ms | 3,8 ms | 10,1 ms | 0 | 0,2% / 0,3% | 9,05 MiB |
| Dopo il carico | 39 | 0,1 ms | 0,1 ms | 0,3 ms | 0,3 ms | 0 | 0,2% / 0,3% | 8,87 MiB |

L'interfaccia ha continuato a rispondere (nessun timeout su 2000 ms per sondaggio). Il massimo di 35,9 ms prima del carico è un episodio isolato: il p95 della stessa fase è di 0,3 ms.

## Come ripetere le misure

```powershell
cargo xtask bench --runs 5 --secs 60 --warmup 10 --tab processes
cargo xtask bench --taskmgr --runs 5 --secs 60 --warmup 10    # terminale amministratore, nessun Gestione attività aperto
cargo xtask stress --secs 20 --cpu --memory
```

`--out <file>` aggiunge il rapporto in Markdown a un file; `--real-settings` usa il vero `%APPDATA%` (non riproducibile); `--exe <percorso>` misura un altro eseguibile.
