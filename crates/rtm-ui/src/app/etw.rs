//! App side of the ETW columns: which sources the process table needs, and feeding its
//! Network and Disk columns from the shared monitor of [`crate::etw_host`].

use super::App;
use crate::{
    commands::Tab,
    etw_host::Demand,
    strings::Key,
    view_model::{Column, EtwTable},
};
use rtm_core::model::{SamplingMode, Snapshot};
use std::sync::Arc;

impl App {
    /// Declares which ETW sources the process table needs. Called whenever the tab, the
    /// columns, the window state or the compact mode may have changed; the host starts,
    /// restarts or stops its single monitor to match, and runs none while nothing needs it.
    pub(super) fn update_etw_demand(&mut self, show_processes: bool) {
        let network = show_processes && self.processes.column_visible(Column::Network);
        let disk = show_processes && self.processes.column_visible(Column::Disk);
        self.etw.set(Demand::NetworkColumn, network);
        self.etw.set(Demand::DiskColumn, disk);
        self.refresh_etw_columns();
    }

    /// The columns have numbers only from what the running monitor collects. The monitor
    /// starts on its own thread, so this is also checked with every snapshot.
    fn refresh_etw_columns(&mut self) {
        let kinds = self.etw.kinds();
        let now_network = self.etw.demanded(Demand::NetworkColumn) && kinds.network;
        let now_disk = self.etw.demanded(Demand::DiskColumn) && kinds.disk;
        let current = &self.processes.state.etw;
        if current.network != now_network || current.disk != now_disk {
            self.processes.state.etw = Arc::new(EtwTable {
                network: now_network,
                disk: now_disk,
                rates: Default::default(),
            });
        }
    }

    /// Reads the rates of the last closed window into the table the rows are built from.
    /// Runs before the process view rebuilds its rows for the new snapshot.
    pub(super) fn update_etw(&mut self, snapshot: &Snapshot) {
        self.refresh_etw_columns();
        let table = &self.processes.state.etw;
        if snapshot.mode != SamplingMode::Full || !(table.network || table.disk) {
            return;
        }
        for key in &snapshot.exited {
            self.etw.forget_pid(key.pid);
        }
        self.processes.state.etw = Arc::new(EtwTable {
            network: table.network,
            disk: table.disk,
            rates: self.etw.rates(),
        });
    }

    /// The explanation shown in the status bar while the Network column cannot have numbers.
    pub(super) fn etw_note(&self) -> Option<&'static str> {
        (!self.compact_mode
            && self.tab == Tab::Processes
            && !self.etw.available()
            && self.processes.column_visible(Column::Network))
        .then(|| self.language.get(Key::NetworkNeedsAdmin))
    }
}
