//! Local TCP connections and UDP endpoints, with their owning process IDs.

use std::{
    ffi::c_void,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
};

use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP_STATE_CLOSE_WAIT, MIB_TCP_STATE_CLOSED,
        MIB_TCP_STATE_CLOSING, MIB_TCP_STATE_DELETE_TCB, MIB_TCP_STATE_ESTAB,
        MIB_TCP_STATE_FIN_WAIT1, MIB_TCP_STATE_FIN_WAIT2, MIB_TCP_STATE_LAST_ACK,
        MIB_TCP_STATE_LISTEN, MIB_TCP_STATE_SYN_RCVD, MIB_TCP_STATE_SYN_SENT,
        MIB_TCP_STATE_TIME_WAIT, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    },
    Networking::WinSock::{AF_INET, AF_INET6},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TcpState {
    Closed,
    Listen,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    DeleteTcb,
    Unknown(u32),
}

impl From<u32> for TcpState {
    fn from(state: u32) -> Self {
        match state as i32 {
            MIB_TCP_STATE_CLOSED => Self::Closed,
            MIB_TCP_STATE_LISTEN => Self::Listen,
            MIB_TCP_STATE_SYN_SENT => Self::SynSent,
            MIB_TCP_STATE_SYN_RCVD => Self::SynReceived,
            MIB_TCP_STATE_ESTAB => Self::Established,
            MIB_TCP_STATE_FIN_WAIT1 => Self::FinWait1,
            MIB_TCP_STATE_FIN_WAIT2 => Self::FinWait2,
            MIB_TCP_STATE_CLOSE_WAIT => Self::CloseWait,
            MIB_TCP_STATE_CLOSING => Self::Closing,
            MIB_TCP_STATE_LAST_ACK => Self::LastAck,
            MIB_TCP_STATE_TIME_WAIT => Self::TimeWait,
            MIB_TCP_STATE_DELETE_TCB => Self::DeleteTcb,
            _ => Self::Unknown(state),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub protocol: Protocol,
    pub local: SocketAddr,
    /// UDP endpoints and TCP listeners have no remote address.
    pub remote: Option<SocketAddr>,
    pub tcp_state: Option<TcpState>,
    pub pid: u32,
}

/// One socket on the requested port. A process can own more than one such socket.
pub type PortOwner = Connection;

/// Finds sockets bound to a local port, including both address families and transports.
pub fn port_owners(port: u16) -> io::Result<Vec<PortOwner>> {
    let mut owners = connections()?;
    owners.retain(|entry| entry.local.port() == port);
    Ok(owners)
}

/// Lists TCP connections, TCP listeners and UDP endpoints for IPv4 and IPv6.
pub fn connections() -> io::Result<Vec<Connection>> {
    let mut result = Vec::new();
    // SAFETY: Each family and table class is paired with its matching C row type.
    // All four row types contain only integers and byte arrays.
    unsafe {
        append_table::<MIB_TCPROW_OWNER_PID>(&mut result, |buffer, size| {
            GetExtendedTcpTable(buffer, size, 0, AF_INET.into(), TCP_TABLE_OWNER_PID_ALL, 0)
        })?;
        append_table::<MIB_TCP6ROW_OWNER_PID>(&mut result, |buffer, size| {
            GetExtendedTcpTable(buffer, size, 0, AF_INET6.into(), TCP_TABLE_OWNER_PID_ALL, 0)
        })?;
        append_table::<MIB_UDPROW_OWNER_PID>(&mut result, |buffer, size| {
            GetExtendedUdpTable(buffer, size, 0, AF_INET.into(), UDP_TABLE_OWNER_PID, 0)
        })?;
        append_table::<MIB_UDP6ROW_OWNER_PID>(&mut result, |buffer, size| {
            GetExtendedUdpTable(buffer, size, 0, AF_INET6.into(), UDP_TABLE_OWNER_PID, 0)
        })?;
    }
    Ok(result)
}

/// The query must return a DWORD row count followed by C rows of type T.
/// All bit patterns of T must be valid.
unsafe fn append_table<T: Copy + Into<Connection>>(
    result: &mut Vec<Connection>,
    query: impl Fn(*mut c_void, &mut u32) -> u32,
) -> io::Result<()> {
    let mut buffer = Vec::<u32>::new();
    let mut size = 0;
    // The table can grow between reporting a required size and filling the buffer.
    for _ in 0..5 {
        let out = if buffer.is_empty() {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        match query(out, &mut size) {
            NO_ERROR => {
                let count = buffer.first().copied().unwrap_or(0) as usize;
                let capacity = buffer.len().saturating_sub(1) * size_of::<u32>();
                if count > capacity / size_of::<T>() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid socket table",
                    ));
                }
                // SAFETY: The first DWORD is the count; checked rows fit in the
                // initialized buffer. The callers guarantee their layout and validity.
                for index in 0..count {
                    let row = unsafe {
                        buffer
                            .as_ptr()
                            .add(1)
                            .cast::<T>()
                            .add(index)
                            .read_unaligned()
                    };
                    result.push(row.into());
                }
                return Ok(());
            }
            ERROR_INSUFFICIENT_BUFFER => {
                buffer.resize((size as usize).div_ceil(size_of::<u32>()), 0);
            }
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
    Err(io::Error::from_raw_os_error(
        ERROR_INSUFFICIENT_BUFFER as i32,
    ))
}

fn ipv4(address: u32, port: u32) -> SocketAddr {
    SocketAddrV4::new(
        Ipv4Addr::from(address.to_ne_bytes()),
        u16::from_be(port as u16),
    )
    .into()
}

fn ipv6(address: [u8; 16], port: u32, scope: u32) -> SocketAddr {
    SocketAddrV6::new(
        Ipv6Addr::from(address),
        u16::from_be(port as u16),
        0,
        u32::from_be(scope),
    )
    .into()
}

impl Connection {
    fn tcp(local: SocketAddr, remote: SocketAddr, state: u32, pid: u32) -> Self {
        let state = TcpState::from(state);
        Self {
            protocol: Protocol::Tcp,
            local,
            remote: (state != TcpState::Listen).then_some(remote),
            tcp_state: Some(state),
            pid,
        }
    }

    fn udp(local: SocketAddr, pid: u32) -> Self {
        Self {
            protocol: Protocol::Udp,
            local,
            remote: None,
            tcp_state: None,
            pid,
        }
    }
}

impl From<MIB_TCPROW_OWNER_PID> for Connection {
    fn from(row: MIB_TCPROW_OWNER_PID) -> Self {
        Self::tcp(
            ipv4(row.dwLocalAddr, row.dwLocalPort),
            ipv4(row.dwRemoteAddr, row.dwRemotePort),
            row.dwState,
            row.dwOwningPid,
        )
    }
}

impl From<MIB_TCP6ROW_OWNER_PID> for Connection {
    fn from(row: MIB_TCP6ROW_OWNER_PID) -> Self {
        Self::tcp(
            ipv6(row.ucLocalAddr, row.dwLocalPort, row.dwLocalScopeId),
            ipv6(row.ucRemoteAddr, row.dwRemotePort, row.dwRemoteScopeId),
            row.dwState,
            row.dwOwningPid,
        )
    }
}

impl From<MIB_UDPROW_OWNER_PID> for Connection {
    fn from(row: MIB_UDPROW_OWNER_PID) -> Self {
        Self::udp(ipv4(row.dwLocalAddr, row.dwLocalPort), row.dwOwningPid)
    }
}

impl From<MIB_UDP6ROW_OWNER_PID> for Connection {
    fn from(row: MIB_UDP6ROW_OWNER_PID) -> Self {
        Self::udp(
            ipv6(row.ucLocalAddr, row.dwLocalPort, row.dwLocalScopeId),
            row.dwOwningPid,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn finds_own_listener_and_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let client = TcpStream::connect(address).unwrap();
        let (_accepted, peer) = listener.accept().unwrap();
        let entries = port_owners(address.port()).unwrap();

        assert!(entries.contains(&Connection {
            protocol: Protocol::Tcp,
            local: address,
            remote: None,
            tcp_state: Some(TcpState::Listen),
            pid: std::process::id(),
        }));
        assert_eq!(peer, client.local_addr().unwrap());
        assert!(entries.contains(&Connection {
            protocol: Protocol::Tcp,
            local: address,
            remote: Some(peer),
            tcp_state: Some(TcpState::Established),
            pid: std::process::id(),
        }));
    }

    #[test]
    fn finds_own_udp_endpoint() {
        let socket = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let address = socket.local_addr().unwrap();
        assert!(port_owners(address.port()).unwrap().contains(&Connection {
            protocol: Protocol::Udp,
            local: address,
            remote: None,
            tcp_state: None,
            pid: std::process::id(),
        }));
    }
}
