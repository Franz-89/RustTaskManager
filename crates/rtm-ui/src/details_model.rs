//! Pure logic of the process details pane: the text of every field, the rows of the
//! Network and Modules lists, and the plain-language VirusTotal answers. Nothing here
//! touches the window, so all of it is unit tested.

use crate::{
    commands::Command,
    details_pane::{Field, FieldStyle},
    format::NumberFormat,
    strings::{Key, Language},
};
use rtm_core::{
    etw::{ConnTraffic, NetProtocol},
    model::Signature,
    modules::ModuleInfo,
    ports::{Connection, Protocol, TcpState},
    security::{RiskReason, VtError, VtReport},
};
use std::{cmp::Ordering, net::SocketAddr};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

/// `2024-05-17 14:03:22` in local time for a FILETIME value; `None` for 0 (System).
pub(crate) fn local_datetime(filetime: u64) -> Option<String> {
    if filetime == 0 {
        return None;
    }
    let file_time = FILETIME {
        dwLowDateTime: filetime as u32,
        dwHighDateTime: (filetime >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: Both outputs are writable SYSTEMTIME values, the input FILETIME is valid, and a
    // null time zone selects the current one.
    let converted = unsafe {
        FileTimeToSystemTime(&file_time, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
    };
    converted.then(|| {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
        )
    })
}

/// The short reason shown in the Security column.
pub(crate) fn risk_key(reason: RiskReason) -> Key {
    match reason {
        RiskReason::Temp => Key::SecTemp,
        RiskReason::AppData => Key::SecAppData,
        RiskReason::Downloads => Key::SecDownloads,
        RiskReason::Desktop => Key::SecDesktop,
        RiskReason::RecycleBin => Key::SecRecycleBin,
        RiskReason::RemovableDrive => Key::SecRemovable,
        RiskReason::NetworkLocation => Key::SecNetworkLocation,
    }
}

/// Whether a signature result counts as "not trustworthy": known and missing or broken.
pub(crate) fn is_untrusted(signature: Option<&Signature>) -> bool {
    matches!(signature, Some(Signature::Unsigned | Signature::Invalid))
}

/// The text of the Security column: "Unsigned" when the signature is known to be missing
/// or invalid, then the path-risk reason; empty when there is nothing to report.
pub(crate) fn security_text(
    signature: Option<&Signature>,
    risk: Option<RiskReason>,
    language: Language,
) -> String {
    let mut parts: Vec<&str> = Vec::new();
    match signature {
        Some(Signature::Unsigned) => parts.push(language.get(Key::Unsigned)),
        Some(Signature::Invalid) => parts.push(language.get(Key::InvalidSignature)),
        _ => {}
    }
    if let Some(reason) = risk {
        parts.push(language.get(risk_key(reason)));
    }
    parts.join(" · ")
}

/// The warning line of the General tab for a risky location.
pub(crate) fn risk_warning(reason: RiskReason, language: Language) -> String {
    format!(
        "{}. {}",
        language.get(risk_key(reason)),
        language.get(Key::PaneRiskAdvice)
    )
}

/// What the VirusTotal row says.
pub(crate) fn vt_summary(report: &VtReport, language: Language) -> (String, bool) {
    match report {
        VtReport::Unknown => (language.get(Key::VtUnknown).to_owned(), false),
        VtReport::Known { stats, .. } => {
            let flagged = stats.flagged();
            if flagged == 0 {
                (
                    language
                        .get(Key::VtClean)
                        .replace("{total}", &stats.total().to_string()),
                    false,
                )
            } else {
                (
                    language
                        .get(Key::VtFlagged)
                        .replace("{flagged}", &flagged.to_string())
                        .replace("{total}", &stats.total().to_string()),
                    true,
                )
            }
        }
    }
}

/// A lookup failure in plain words.
pub(crate) fn vt_error_text(error: &VtError, language: Language) -> String {
    match error {
        VtError::RateLimited { retry_after } => language
            .get(Key::VtRateLimit)
            .replace("{seconds}", &(retry_after.as_secs() + 1).to_string()),
        VtError::Unauthorized => language.get(Key::VtBadKey).to_owned(),
        VtError::QuotaExceeded => language.get(Key::VtQuota).to_owned(),
        other => language
            .get(Key::VtFailed)
            .replace("{error}", &other.to_string()),
    }
}

/// The SHA-256 of the image as the General tab shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HashView<'a> {
    Computing,
    Done(&'a str),
    Failed(&'a str),
    /// The process has no readable image file.
    Unavailable,
}

/// The working directory row of the General tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkDirView<'a> {
    Reading,
    Done(&'a str),
    /// Not readable (protected process, other user, or already gone).
    Unavailable,
}

/// The VirusTotal row of the General tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VtView<'a> {
    /// Never asked: no row.
    Idle,
    Checking,
    /// The sentence and whether it is a warning.
    Report(&'a str, bool),
    Failed(&'a str),
}

/// Everything the General tab needs, as plain values.
pub(crate) struct GeneralInput<'a> {
    pub image: Option<&'a str>,
    /// Every stage of the details worker has run: a missing value is final.
    pub complete: bool,
    pub command_line: Option<&'a str>,
    pub work_dir: WorkDirView<'a>,
    pub company: Option<&'a str>,
    pub version: Option<&'a str>,
    pub signature: Option<&'a Signature>,
    pub signature_text: &'a str,
    pub hash: HashView<'a>,
    /// `None` while the location is being classified.
    pub risk: Option<Option<RiskReason>>,
    pub started: Option<String>,
    pub parent: Option<String>,
    pub user: Option<&'a str>,
    pub vt: VtView<'a>,
}

/// The lines of the General tab, in order.
pub(crate) fn general_fields(input: &GeneralInput<'_>, language: Language) -> Vec<Field> {
    let text_or = |value: Option<&str>| -> Field_ {
        match value.filter(|text| !text.is_empty()) {
            Some(text) => (text.to_owned(), FieldStyle::Normal),
            None if input.complete => (
                language.get(Key::PaneNotAvailable).to_owned(),
                FieldStyle::Dim,
            ),
            None => (language.get(Key::PaneComputing).to_owned(), FieldStyle::Dim),
        }
    };
    let mut fields = Vec::new();
    let mut push = |label: Key, (value, style): Field_| {
        fields.push(Field::styled(label, value, style));
    };
    push(Key::FieldImage, text_or(input.image));
    push(Key::FieldCommandLine, text_or(input.command_line));
    push(
        Key::FieldWorkingDirectory,
        match input.work_dir {
            WorkDirView::Reading => (language.get(Key::PaneComputing).to_owned(), FieldStyle::Dim),
            WorkDirView::Done(path) => (path.to_owned(), FieldStyle::Normal),
            WorkDirView::Unavailable => (
                language.get(Key::PaneNotAvailable).to_owned(),
                FieldStyle::Dim,
            ),
        },
    );
    push(Key::FieldPublisher, text_or(input.company));
    push(Key::FieldVersion, text_or(input.version));
    push(
        Key::FieldSignature,
        if input.signature_text.is_empty() {
            (language.get(Key::PaneComputing).to_owned(), FieldStyle::Dim)
        } else if is_untrusted(input.signature) {
            (input.signature_text.to_owned(), FieldStyle::Warning)
        } else {
            (input.signature_text.to_owned(), FieldStyle::Normal)
        },
    );
    push(
        Key::FieldSha256,
        match &input.hash {
            HashView::Computing => (language.get(Key::PaneComputing).to_owned(), FieldStyle::Dim),
            HashView::Done(hex) => ((*hex).to_owned(), FieldStyle::Normal),
            HashView::Failed(error) => (
                language.get(Key::VtHashFailed).replace("{error}", error),
                FieldStyle::Dim,
            ),
            HashView::Unavailable => (
                language.get(Key::PaneNotAvailable).to_owned(),
                FieldStyle::Dim,
            ),
        },
    );
    push(
        Key::FieldLocation,
        match input.risk {
            None if input.image.is_some() => {
                (language.get(Key::PaneComputing).to_owned(), FieldStyle::Dim)
            }
            None => (
                language.get(Key::PaneNotAvailable).to_owned(),
                FieldStyle::Dim,
            ),
            Some(None) => (
                language.get(Key::PaneUsualLocation).to_owned(),
                FieldStyle::Normal,
            ),
            Some(Some(reason)) => (risk_warning(reason, language), FieldStyle::Warning),
        },
    );
    if let Some(started) = &input.started {
        push(Key::FieldStarted, (started.clone(), FieldStyle::Normal));
    }
    if let Some(parent) = &input.parent {
        push(Key::FieldParent, (parent.clone(), FieldStyle::Normal));
    }
    if let Some(user) = input.user.filter(|user| !user.is_empty()) {
        push(Key::FieldUser, (user.to_owned(), FieldStyle::Normal));
    }
    match &input.vt {
        VtView::Idle => {}
        VtView::Checking => push(
            Key::FieldVirusTotal,
            (language.get(Key::VtChecking).to_owned(), FieldStyle::Dim),
        ),
        VtView::Report(text, warning) => {
            push(
                Key::FieldVirusTotal,
                (
                    (*text).to_owned(),
                    if *warning {
                        FieldStyle::Warning
                    } else {
                        FieldStyle::Normal
                    },
                ),
            );
            fields.push(Field::styled(
                Key::FieldVirusTotal,
                language.get(Key::VtOpenReport),
                FieldStyle::Link(Command::OpenVirusTotalReport),
            ));
        }
        VtView::Failed(text) => push(
            Key::FieldVirusTotal,
            ((*text).to_owned(), FieldStyle::Warning),
        ),
    }
    fields
}

type Field_ = (String, FieldStyle);

/// One line of the Network tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NetRow {
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub state: Option<TcpState>,
    /// Bytes per second; `None` while no traffic capture runs.
    pub sent: Option<u64>,
    pub received: Option<u64>,
}

fn same_protocol(a: Protocol, b: NetProtocol) -> bool {
    matches!(
        (a, b),
        (Protocol::Tcp, NetProtocol::Tcp) | (Protocol::Udp, NetProtocol::Udp)
    )
}

fn state_rank(row: &NetRow) -> u8 {
    match row.state {
        Some(TcpState::Established) => 0,
        Some(TcpState::Listen) => 2,
        None => 3,
        Some(_) => 1,
    }
}

/// The rows of one process: established connections first, then the others, then the
/// listeners and UDP endpoints. `traffic` is `None` when no capture runs.
pub(crate) fn net_rows(connections: &[Connection], traffic: Option<&[ConnTraffic]>) -> Vec<NetRow> {
    let mut rows: Vec<NetRow> = connections
        .iter()
        .map(|connection| {
            let (sent, received) = match traffic {
                None => (None, None),
                Some(traffic) => {
                    let (mut sent, mut received) = (0, 0);
                    for entry in traffic.iter().filter(|entry| {
                        entry.pid == connection.pid
                            && same_protocol(connection.protocol, entry.protocol)
                            && entry.local.port() == connection.local.port()
                            && (connection.protocol == Protocol::Udp
                                || connection.remote == Some(entry.remote))
                    }) {
                        sent += entry.sent_per_sec;
                        received += entry.recv_per_sec;
                    }
                    (Some(sent), Some(received))
                }
            };
            NetRow {
                protocol: connection.protocol,
                local: connection.local,
                remote: connection.remote,
                state: connection.tcp_state,
                sent,
                received,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        state_rank(a)
            .cmp(&state_rank(b))
            .then_with(|| a.local.port().cmp(&b.local.port()))
            .then_with(|| {
                a.remote
                    .map(|r| (r.ip().to_string(), r.port()))
                    .cmp(&b.remote.map(|r| (r.ip().to_string(), r.port())))
            })
    });
    rows
}

pub(crate) fn state_key(state: TcpState) -> Key {
    match state {
        TcpState::Closed => Key::TcpClosed,
        TcpState::Listen => Key::TcpListen,
        TcpState::SynSent => Key::TcpSynSent,
        TcpState::SynReceived => Key::TcpSynReceived,
        TcpState::Established => Key::TcpEstablished,
        TcpState::FinWait1 => Key::TcpFinWait1,
        TcpState::FinWait2 => Key::TcpFinWait2,
        TcpState::CloseWait => Key::TcpCloseWait,
        TcpState::Closing => Key::TcpClosing,
        TcpState::LastAck => Key::TcpLastAck,
        TcpState::TimeWait => Key::TcpTimeWait,
        TcpState::DeleteTcb => Key::TcpDeleteTcb,
        TcpState::Unknown(_) => Key::Unknown,
    }
}

/// The text of a cell of the Network list.
pub(crate) fn net_cell(
    row: &NetRow,
    column: NetColumn,
    language: Language,
    numbers: &NumberFormat,
) -> String {
    match column {
        NetColumn::Protocol => match row.protocol {
            Protocol::Tcp => "TCP".to_owned(),
            Protocol::Udp => "UDP".to_owned(),
        },
        NetColumn::LocalAddress => row.local.ip().to_string(),
        NetColumn::LocalPort => row.local.port().to_string(),
        NetColumn::RemoteAddress => row
            .remote
            .filter(|remote| !remote.ip().is_unspecified())
            .map(|remote| remote.ip().to_string())
            .unwrap_or_default(),
        NetColumn::RemotePort => row
            .remote
            .filter(|remote| !remote.ip().is_unspecified())
            .map(|remote| remote.port().to_string())
            .unwrap_or_default(),
        NetColumn::State => row
            .state
            .map(|state| language.get(state_key(state)).to_owned())
            .unwrap_or_default(),
        NetColumn::Sent => row.sent.map_or_else(
            || language.get(Key::Unavailable).to_owned(),
            |bytes| numbers.rate(bytes as f64),
        ),
        NetColumn::Received => row.received.map_or_else(
            || language.get(Key::Unavailable).to_owned(),
            |bytes| numbers.rate(bytes as f64),
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NetColumn {
    Protocol,
    LocalAddress,
    LocalPort,
    RemoteAddress,
    RemotePort,
    State,
    Sent,
    Received,
}

impl NetColumn {
    pub const ALL: [Self; 8] = [
        Self::Protocol,
        Self::LocalAddress,
        Self::LocalPort,
        Self::RemoteAddress,
        Self::RemotePort,
        Self::State,
        Self::Sent,
        Self::Received,
    ];

    pub fn title(self) -> Key {
        match self {
            Self::Protocol => Key::NetProtocol,
            Self::LocalAddress => Key::NetLocalAddress,
            Self::LocalPort => Key::NetLocalPort,
            Self::RemoteAddress => Key::NetRemoteAddress,
            Self::RemotePort => Key::NetRemotePort,
            Self::State => Key::NetState,
            Self::Sent => Key::NetSent,
            Self::Received => Key::NetReceived,
        }
    }

    /// The plain-language explanation of the column, for the header tooltip.
    pub fn help(self) -> Option<Key> {
        match self {
            Self::Protocol => Some(Key::HelpNetProtocol),
            Self::LocalPort => Some(Key::HelpNetLocalPort),
            Self::RemotePort => Some(Key::HelpNetRemotePort),
            Self::State => Some(Key::HelpNetState),
            _ => None,
        }
    }

    pub fn width(self) -> u16 {
        match self {
            Self::Protocol => 70,
            Self::LocalAddress | Self::RemoteAddress => 180,
            Self::LocalPort | Self::RemotePort => 90,
            Self::State => 120,
            Self::Sent | Self::Received => 100,
        }
    }

    pub fn numeric(self) -> bool {
        matches!(
            self,
            Self::LocalPort | Self::RemotePort | Self::Sent | Self::Received
        )
    }
}

/// One line of the Modules list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModRow {
    pub name: String,
    pub path: String,
    pub base: u64,
    pub size: u64,
    /// `name` and `path` in lower case, for the filter.
    search: String,
}

impl ModRow {
    pub fn new(module: &ModuleInfo) -> Self {
        let name = module.name();
        let path = module.path.display().to_string();
        let search = format!("{name}\n{path}").to_lowercase();
        Self {
            name,
            path,
            base: module.base,
            size: module.size,
            search,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModColumn {
    Name,
    Path,
    Base,
    Size,
}

impl ModColumn {
    pub const ALL: [Self; 4] = [Self::Name, Self::Path, Self::Base, Self::Size];

    pub fn title(self) -> Key {
        match self {
            Self::Name => Key::ModName,
            Self::Path => Key::Path,
            Self::Base => Key::ModBase,
            Self::Size => Key::ModSize,
        }
    }

    /// The plain-language explanation of the column, for the header tooltip.
    pub fn help(self) -> Option<Key> {
        matches!(self, Self::Base).then_some(Key::HelpModBase)
    }

    pub fn width(self) -> u16 {
        match self {
            Self::Name => 200,
            Self::Path => 420,
            Self::Base => 150,
            Self::Size => 100,
        }
    }

    pub fn numeric(self) -> bool {
        matches!(self, Self::Base | Self::Size)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModSort {
    pub column: ModColumn,
    pub descending: bool,
}

impl Default for ModSort {
    fn default() -> Self {
        Self {
            column: ModColumn::Base,
            descending: false,
        }
    }
}

pub(crate) fn mod_cell(row: &ModRow, column: ModColumn, numbers: &NumberFormat) -> String {
    match column {
        ModColumn::Name => row.name.clone(),
        ModColumn::Path => row.path.clone(),
        ModColumn::Base => format!("0x{:012X}", row.base),
        ModColumn::Size => numbers.memory(row.size),
    }
}

/// The indexes of the rows that match `filter` (case-insensitive, name or path), in the
/// order of `sort`.
pub(crate) fn visible_modules(rows: &[ModRow], filter: &str, sort: ModSort) -> Vec<usize> {
    let needle = filter.trim().to_lowercase();
    let mut shown: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| needle.is_empty() || row.search.contains(&needle))
        .map(|(index, _)| index)
        .collect();
    shown.sort_by(|&a, &b| {
        let (x, y) = (&rows[a], &rows[b]);
        let order = match sort.column {
            ModColumn::Name => x.name.to_lowercase().cmp(&y.name.to_lowercase()),
            ModColumn::Path => x.path.to_lowercase().cmp(&y.path.to_lowercase()),
            ModColumn::Base => x.base.cmp(&y.base),
            ModColumn::Size => x.size.cmp(&y.size),
        };
        let order = if sort.descending {
            order.reverse()
        } else {
            order
        };
        order.then(a.cmp(&b)).then(Ordering::Equal)
    });
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::security::VtStats;
    use std::{net::IpAddr, path::PathBuf, time::Duration};

    #[test]
    fn each_port_column_has_its_own_help() {
        assert_eq!(NetColumn::LocalPort.help(), Some(Key::HelpNetLocalPort));
        assert_eq!(NetColumn::RemotePort.help(), Some(Key::HelpNetRemotePort));
    }

    fn addr(ip: &str, port: u16) -> SocketAddr {
        SocketAddr::new(ip.parse::<IpAddr>().expect("valid test address"), port)
    }

    fn connection(
        pid: u32,
        local: u16,
        remote: Option<(&str, u16)>,
        state: TcpState,
    ) -> Connection {
        Connection {
            protocol: Protocol::Tcp,
            local: addr("10.0.0.2", local),
            remote: remote.map(|(ip, port)| addr(ip, port)),
            tcp_state: Some(state),
            pid,
        }
    }

    #[test]
    fn the_security_text_names_unsigned_programs_and_risky_places() {
        let language = Language::English;
        assert_eq!(
            security_text(
                Some(&Signature::Unsigned),
                Some(RiskReason::Downloads),
                language
            ),
            "Unsigned · Runs from Downloads"
        );
        assert_eq!(
            security_text(Some(&Signature::Unsigned), None, language),
            "Unsigned"
        );
        assert_eq!(
            security_text(None, Some(RiskReason::Temp), language),
            "Runs from a temporary folder"
        );
        let signed = Signature::Signed {
            signer: "Contoso".into(),
        };
        assert_eq!(security_text(Some(&signed), None, language), "");
        assert_eq!(security_text(Some(&Signature::Pending), None, language), "");
        assert_eq!(security_text(Some(&Signature::Unknown), None, language), "");
    }

    #[test]
    fn untrusted_means_known_missing_or_broken() {
        assert!(is_untrusted(Some(&Signature::Unsigned)));
        assert!(is_untrusted(Some(&Signature::Invalid)));
        assert!(!is_untrusted(Some(&Signature::Pending)));
        assert!(!is_untrusted(Some(&Signature::Unknown)));
        assert!(!is_untrusted(None));
    }

    #[test]
    fn the_risk_warning_explains_the_place() {
        let text = risk_warning(RiskReason::Downloads, Language::English);
        assert!(text.starts_with("Runs from Downloads. "));
        assert!(text.contains("make sure you know this one") || text.contains("Make sure"));
    }

    #[test]
    fn virustotal_answers_are_in_plain_words() {
        let language = Language::English;
        let known = VtReport::Known {
            stats: VtStats {
                malicious: 10,
                suspicious: 2,
                harmless: 0,
                undetected: 60,
            },
            last_analysis_date: None,
        };
        assert_eq!(
            vt_summary(&known, language),
            ("12/72 engines flag this file".to_owned(), true)
        );
        let clean = VtReport::Known {
            stats: VtStats {
                malicious: 0,
                suspicious: 0,
                harmless: 60,
                undetected: 12,
            },
            last_analysis_date: None,
        };
        assert_eq!(
            vt_summary(&clean, language),
            ("No engine flags this file (72 engines)".to_owned(), false)
        );
        assert_eq!(
            vt_summary(&VtReport::Unknown, language),
            ("Unknown to VirusTotal".to_owned(), false)
        );
        assert_eq!(
            vt_error_text(
                &VtError::RateLimited {
                    retry_after: Duration::from_secs(41)
                },
                language
            ),
            "VirusTotal allows few checks per minute: try again in 42 s"
        );
        assert!(vt_error_text(&VtError::Unauthorized, language).contains("rejected"));
        assert!(vt_error_text(&VtError::Http(500), language).contains("HTTP 500"));
    }

    #[test]
    fn rows_sort_established_first_and_listeners_last() {
        let connections = vec![
            connection(7, 80, None, TcpState::Listen),
            connection(7, 5000, Some(("1.2.3.4", 443)), TcpState::Established),
            connection(7, 5001, Some(("1.2.3.5", 443)), TcpState::TimeWait),
        ];
        let rows = net_rows(&connections, None);
        let states: Vec<_> = rows.iter().map(|row| row.state).collect();
        assert_eq!(
            states,
            [
                Some(TcpState::Established),
                Some(TcpState::TimeWait),
                Some(TcpState::Listen)
            ]
        );
        assert!(rows.iter().all(|row| row.sent.is_none()));
    }

    #[test]
    fn traffic_is_joined_by_socket_pair() {
        let connections = vec![
            connection(7, 5000, Some(("1.2.3.4", 443)), TcpState::Established),
            connection(7, 5001, Some(("1.2.3.5", 443)), TcpState::Established),
        ];
        let traffic = [ConnTraffic {
            pid: 7,
            protocol: NetProtocol::Tcp,
            local: addr("10.0.0.2", 5001),
            remote: addr("1.2.3.5", 443),
            sent_per_sec: 100,
            recv_per_sec: 2000,
        }];
        let rows = net_rows(&connections, Some(&traffic));
        assert_eq!(rows[0].local.port(), 5000);
        assert_eq!((rows[0].sent, rows[0].received), (Some(0), Some(0)));
        assert_eq!((rows[1].sent, rows[1].received), (Some(100), Some(2000)));
    }

    #[test]
    fn udp_traffic_is_joined_by_local_port() {
        let connections = vec![Connection {
            protocol: Protocol::Udp,
            local: addr("0.0.0.0", 5353),
            remote: None,
            tcp_state: None,
            pid: 9,
        }];
        let traffic = [ConnTraffic {
            pid: 9,
            protocol: NetProtocol::Udp,
            local: addr("10.0.0.2", 5353),
            remote: addr("224.0.0.251", 5353),
            sent_per_sec: 5,
            recv_per_sec: 6,
        }];
        let rows = net_rows(&connections, Some(&traffic));
        assert_eq!((rows[0].sent, rows[0].received), (Some(5), Some(6)));
    }

    #[test]
    fn cells_show_ports_states_and_missing_traffic() {
        let numbers = NumberFormat::current(Language::English);
        let rows = net_rows(&[connection(1, 80, None, TcpState::Listen)], None);
        let row = &rows[0];
        let language = Language::English;
        assert_eq!(
            net_cell(row, NetColumn::LocalPort, language, &numbers),
            "80"
        );
        assert_eq!(
            net_cell(row, NetColumn::RemoteAddress, language, &numbers),
            ""
        );
        assert_eq!(
            net_cell(row, NetColumn::State, language, &numbers),
            "Listening"
        );
        assert_eq!(net_cell(row, NetColumn::Sent, language, &numbers), "—");
    }

    fn module(path: &str, base: u64, size: u64) -> ModRow {
        ModRow::new(&ModuleInfo {
            path: PathBuf::from(path),
            base,
            size,
        })
    }

    #[test]
    fn the_module_filter_matches_name_and_path() {
        let rows = vec![
            module(r"C:\Windows\System32\ntdll.dll", 0x7ff0_0000, 100),
            module(r"C:\App\plugin.dll", 0x1000, 50),
            module(r"C:\App\app.exe", 0x400, 10),
        ];
        let by_base = ModSort::default();
        assert_eq!(visible_modules(&rows, "", by_base), [2, 1, 0]);
        assert_eq!(visible_modules(&rows, "PLUGIN", by_base), [1]);
        assert_eq!(visible_modules(&rows, "c:\\app", by_base), [2, 1]);
        assert!(visible_modules(&rows, "nothing", by_base).is_empty());
        let by_size = ModSort {
            column: ModColumn::Size,
            descending: true,
        };
        assert_eq!(visible_modules(&rows, "", by_size), [0, 1, 2]);
        let by_name = ModSort {
            column: ModColumn::Name,
            descending: false,
        };
        assert_eq!(visible_modules(&rows, "", by_name), [2, 0, 1]);
    }

    #[test]
    fn module_cells_use_hex_addresses() {
        let numbers = NumberFormat::current(Language::English);
        let row = module(r"C:\x\a.dll", 0x7ff6_1234_0000, 4096);
        assert_eq!(mod_cell(&row, ModColumn::Base, &numbers), "0x7FF612340000");
        assert_eq!(mod_cell(&row, ModColumn::Name, &numbers), "a.dll");
    }

    fn input<'a>() -> GeneralInput<'a> {
        GeneralInput {
            image: Some(r"C:\Users\Ann\Downloads\tool.exe"),
            complete: true,
            command_line: None,
            work_dir: WorkDirView::Done(r"C:\Users\Ann\Downloads"),
            company: Some("Contoso"),
            version: Some("1.2.3"),
            signature: Some(&Signature::Unsigned),
            signature_text: "Unsigned",
            hash: HashView::Computing,
            risk: Some(Some(RiskReason::Downloads)),
            started: Some("2024-05-17 14:03:22".into()),
            parent: Some("explorer.exe (PID 100)".into()),
            user: Some("PC\\Ann"),
            vt: VtView::Idle,
        }
    }

    fn value_of(fields: &[Field], label: Key) -> Option<&Field> {
        fields.iter().find(|field| field.label == label)
    }

    #[test]
    fn general_fields_warn_about_unsigned_programs_in_risky_places() {
        let fields = general_fields(&input(), Language::English);
        let signature = value_of(&fields, Key::FieldSignature).expect("signature row");
        assert_eq!(signature.style, FieldStyle::Warning);
        let location = value_of(&fields, Key::FieldLocation).expect("location row");
        assert_eq!(location.style, FieldStyle::Warning);
        assert!(location.value.starts_with("Runs from Downloads. "));
        let command = value_of(&fields, Key::FieldCommandLine).expect("command row");
        assert_eq!(command.value, "Not available");
        assert!(value_of(&fields, Key::FieldVirusTotal).is_none());
        assert_eq!(
            value_of(&fields, Key::FieldSha256).map(|f| f.value.as_str()),
            Some("Computing…")
        );
    }

    #[test]
    fn general_fields_wait_for_stages_that_have_not_run() {
        let mut pending = input();
        pending.complete = false;
        pending.image = None;
        pending.risk = None;
        pending.signature = None;
        pending.signature_text = "";
        let fields = general_fields(&pending, Language::English);
        for label in [Key::FieldImage, Key::FieldSignature, Key::FieldCommandLine] {
            assert_eq!(
                value_of(&fields, label).map(|f| f.value.as_str()),
                Some("Computing…")
            );
        }
        assert_eq!(
            value_of(&fields, Key::FieldLocation).map(|f| f.value.as_str()),
            Some("Not available")
        );
    }

    #[test]
    fn a_virustotal_report_adds_a_link_row() {
        let mut checked = input();
        checked.hash = HashView::Done("ab12");
        checked.risk = Some(None);
        checked.vt = VtView::Report("12/72 engines flag this file", true);
        let fields = general_fields(&checked, Language::English);
        let rows: Vec<_> = fields
            .iter()
            .filter(|field| field.label == Key::FieldVirusTotal)
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].style, FieldStyle::Warning);
        assert_eq!(
            rows[1].style,
            FieldStyle::Link(Command::OpenVirusTotalReport)
        );
        assert_eq!(
            value_of(&fields, Key::FieldLocation).map(|f| f.value.as_str()),
            Some("Usual location")
        );
        checked.vt = VtView::Failed("rate limit");
        let fields = general_fields(&checked, Language::English);
        assert_eq!(
            fields
                .iter()
                .filter(|field| field.label == Key::FieldVirusTotal)
                .count(),
            1
        );
    }

    #[test]
    fn local_datetime_has_the_expected_shape() {
        assert_eq!(local_datetime(0), None);
        // 2024-01-01 00:00:00 UTC as FILETIME.
        let text = local_datetime(133_485_408_000_000_000).expect("converts");
        assert_eq!(text.len(), 19);
        assert!(text.starts_with("2023-12-3") || text.starts_with("2024-01-0"));
    }
}
