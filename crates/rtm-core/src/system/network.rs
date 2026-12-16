use std::{
    collections::HashMap,
    ptr::{self, NonNull},
    sync::Arc,
    time::{Duration, Instant},
};

use windows_sys::Win32::NetworkManagement::{
    IpHelper::{
        FreeMibTable, GetIfEntry2, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2,
        MIB_IF_TABLE2,
    },
    Ndis::IfOperStatusUp,
};

use crate::model::NetworkStats;

use super::{bytes_per_second, utf16z};

struct IfTable(NonNull<MIB_IF_TABLE2>);

impl IfTable {
    fn get() -> Option<Self> {
        let mut table = ptr::null_mut();
        // SAFETY: table points to writable storage for the returned table pointer.
        let result = unsafe { GetIfTable2(&mut table) };
        if result == 0 {
            NonNull::new(table).map(Self)
        } else {
            None
        }
    }

    fn rows(&self) -> &[MIB_IF_ROW2] {
        let table = self.0.as_ptr();
        // SAFETY: GetIfTable2 allocates this table with NumEntries trailing rows.
        // The raw field address accounts for the native padding after NumEntries.
        unsafe {
            let count = (*table).NumEntries as usize;
            std::slice::from_raw_parts((&raw const (*table).Table).cast::<MIB_IF_ROW2>(), count)
        }
    }
}

impl Drop for IfTable {
    fn drop(&mut self) {
        // SAFETY: GetIfTable2 allocated this table and this guard owns it.
        unsafe { FreeMibTable(self.0.as_ptr().cast()) }
    }
}

struct Interface {
    name: Arc<str>,
    alias: [u16; 257],
    received: u64,
    sent: u64,
    seen: bool,
}

/// How often the full interface table is re-read to notice added or removed adapters.
const ENUMERATE_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct NetworkCollector {
    interfaces: HashMap<u64, Interface>,
    /// LUIDs of the interfaces that passed the filter at the last enumeration.
    luids: Vec<u64>,
    enumerated_at: Option<Instant>,
    /// Set when a cached interface vanished or went down, forcing a re-enumeration.
    stale: bool,
}

/// Whether a row describes an up, non-loopback hardware interface.
fn is_interesting(row: &MIB_IF_ROW2) -> bool {
    // Windows SDK netioapi.h: HardwareInterface is the low bit.
    const HARDWARE_INTERFACE: u8 = 1;
    row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0
        && row.Type != IF_TYPE_SOFTWARE_LOOPBACK
        && row.OperStatus == IfOperStatusUp
}

impl NetworkCollector {
    pub(super) fn sample(&mut self, elapsed: Duration) -> Box<[NetworkStats]> {
        let now = Instant::now();
        let seconds = elapsed.as_secs_f64();
        let enumerate = self.stale
            || self
                .enumerated_at
                .is_none_or(|last| now - last >= ENUMERATE_INTERVAL);
        let mut stats = Vec::with_capacity(self.luids.len());
        if enumerate {
            let Some(table) = IfTable::get() else {
                self.interfaces.clear();
                self.luids.clear();
                self.enumerated_at = None;
                return Box::default();
            };
            self.enumerated_at = Some(now);
            self.stale = false;
            self.luids.clear();
            for row in table.rows().iter().filter(|row| is_interesting(row)) {
                // SAFETY: Value is the integer view of the initialized NET_LUID union.
                self.luids.push(unsafe { row.InterfaceLuid.Value });
                stats.push(self.record(row, seconds));
            }
        } else {
            // GetIfTable2 costs over a millisecond; reading the known rows is far cheaper.
            for index in 0..self.luids.len() {
                let mut row = MIB_IF_ROW2::default();
                row.InterfaceLuid.Value = self.luids[index];
                // SAFETY: row is writable and carries the LUID that selects the interface.
                let result = unsafe { GetIfEntry2(&mut row) };
                if result == 0 && is_interesting(&row) {
                    stats.push(self.record(&row, seconds));
                } else {
                    self.stale = true;
                }
            }
        }
        self.interfaces
            .retain(|_, iface| std::mem::take(&mut iface.seen));
        stats.into_boxed_slice()
    }

    fn record(&mut self, row: &MIB_IF_ROW2, seconds: f64) -> NetworkStats {
        // SAFETY: Value is the integer view of the initialized NET_LUID union.
        let luid = unsafe { row.InterfaceLuid.Value };
        let alias = utf16z(&row.Alias);
        let iface = self.interfaces.entry(luid).or_insert_with(|| Interface {
            name: Arc::from(String::from_utf16_lossy(alias)),
            alias: row.Alias,
            received: row.InOctets,
            sent: row.OutOctets,
            seen: false,
        });
        if utf16z(&iface.alias) != alias {
            iface.name = Arc::from(String::from_utf16_lossy(alias));
            iface.alias = row.Alias;
        }
        let stats = NetworkStats {
            name: Arc::clone(&iface.name),
            received_bytes_per_sec: bytes_per_second(iface.received, row.InOctets, seconds),
            sent_bytes_per_sec: bytes_per_second(iface.sent, row.OutOctets, seconds),
            link_speed_bits_per_sec: row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed),
        };
        iface.received = row.InOctets;
        iface.sent = row.OutOctets;
        iface.seen = true;
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_path_reports_the_same_interfaces_as_enumeration() {
        let mut collector = NetworkCollector::default();
        let first = collector.sample(Duration::ZERO);
        assert!(!collector.stale);
        let second = collector.sample(Duration::from_secs(1));
        let names = |stats: &[NetworkStats]| {
            let mut names: Vec<_> = stats.iter().map(|s| s.name.to_string()).collect();
            names.sort();
            names
        };
        assert_eq!(names(&first), names(&second));
        assert_eq!(collector.luids.len(), first.len());
    }
}
