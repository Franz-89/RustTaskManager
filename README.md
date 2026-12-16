# RustTaskManager

RustTaskManager è un task manager nativo per Windows 10 e 11, scritto in Rust. L'obiettivo è offrire un avvio rapido, un basso consumo di memoria e un'interfaccia reattiva anche sotto carico. La fase 0 apre una finestra Win32 vuota e introduce il banco di misura.

## Compilazione

Su Windows x64, con Rustup e i Build Tools di Visual Studio per C++ con Windows SDK:

```powershell
cargo build --workspace
cargo build --release -p rtm
.\target\release\rtm.exe
```

## Benchmark

```powershell
cargo xtask bench
cargo xtask bench --runs 3 --secs 5 --out misure.md
cargo xtask bench --exe .\percorso\app.exe
cargo xtask bench --taskmgr
cargo xtask bench --help
```

Il comando compila e misura `rtm.exe` per impostazione predefinita. Esegue cinque avvii a caldo e campiona memoria e CPU per 60 secondi durante l'ultimo avvio. `--out` aggiunge il risultato Markdown al file indicato. Per misurare Gestione attività, esegui il comando da un terminale con privilegi di amministratore dopo aver chiuso eventuali istanze aperte.

[Piano di lavoro](docs/plans/rust-task-manager-plan.md)
