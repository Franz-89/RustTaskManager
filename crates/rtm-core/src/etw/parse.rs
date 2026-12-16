//! Decoding of the ETW event payloads we consume, from fixed layouts.
//!
//! The layouts were read from the provider manifests installed on Windows 10 19045 with
//! `Get-WinEvent -ListProvider <name>` (`ProviderMetadata.Events[].Template`), which is the
//! same data `wevtutil gp` and `TdhEnumerateProviderFieldInformation` expose:
//!
//! Microsoft-Windows-Kernel-Network (`{7DD42A49-5329-4832-8DFD-43D979153A88}`), version 0:
//! - TCPv4 send/recv, ids 10/11: `PID u32, size u32, daddr u32, saddr u32, dport u16,
//!   sport u16, ...` (send also has `startime, endtime`, then `seqnum, connid`).
//! - TCPv6 ids 26/27: same with `daddr`/`saddr` as 16 raw bytes.
//! - UDPv4 ids 42/43 and UDPv6 ids 58/59: the same leading fields, then `seqnum, connid`.
//!   Addresses are in network byte order (`win:IPv4`, `win:IPv6`); ports are big endian
//!   (`win:Port`). Only the leading fields are read, the tail differs by event and is
//!   ignored. The `PID` field is the owner process (the event header pid is not reliable
//!   because the stack often runs in a system thread). For send events the local endpoint
//!   is `saddr:sport`; for receive events the manifest message reads "received from
//!   `saddr:sport` to `daddr:dport`", so the remote endpoint is `saddr:sport` and the local
//!   one is `daddr:dport`.
//!
//! Microsoft-Windows-Kernel-File (`{EDD08927-9CC4-4E65-B970-C2560FB5C289}`), read = id 15 and
//! write = id 16:
//! - version 0: `ByteOffset u64, Irp ptr, ThreadId ptr, FileObject ptr, FileKey ptr,
//!   IOSize u32, IOFlags u32`.
//! - version 1: `ByteOffset u64, Irp ptr, FileObject ptr, FileKey ptr, IssuingThreadId u32,
//!   IOSize u32, IOFlags u32, ExtraFlags u32`.
//!   The process is the event header pid (events are raised in the context of the issuing
//!   thread). Microsoft-Windows-Kernel-Disk has no pid field at all and its header pid is
//!   usually System, so it is not used.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Which provider raised the event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    KernelNetwork,
    KernelFile,
}

/// Transport of a network event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetProtocol {
    /// Transmission Control Protocol.
    Tcp,
    /// User Datagram Protocol.
    Udp,
}

/// A decoded event relevant to the monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EtwEvent {
    Net {
        pid: u32,
        protocol: NetProtocol,
        sent: bool,
        local: SocketAddr,
        remote: SocketAddr,
        bytes: u32,
    },
    Disk {
        pid: u32,
        write: bool,
        bytes: u32,
    },
}

/// Decodes one event. `header_pid` is `EVENT_HEADER.ProcessId`, `wide_ptr` tells whether the
/// event was logged by a 64-bit process (pointer fields are 8 bytes). Returns `None` for events
/// we do not use and for payloads that are too short.
pub(crate) fn parse_event(
    provider: Provider,
    id: u16,
    version: u8,
    header_pid: u32,
    wide_ptr: bool,
    data: &[u8],
) -> Option<EtwEvent> {
    match provider {
        Provider::KernelNetwork => parse_network(id, data),
        Provider::KernelFile => parse_file(id, version, header_pid, wide_ptr, data),
    }
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn port_at(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

fn parse_network(id: u16, data: &[u8]) -> Option<EtwEvent> {
    let (protocol, sent, v6) = match id {
        10 => (NetProtocol::Tcp, true, false),
        11 => (NetProtocol::Tcp, false, false),
        26 => (NetProtocol::Tcp, true, true),
        27 => (NetProtocol::Tcp, false, true),
        42 => (NetProtocol::Udp, true, false),
        43 => (NetProtocol::Udp, false, false),
        58 => (NetProtocol::Udp, true, true),
        59 => (NetProtocol::Udp, false, true),
        _ => return None,
    };
    let pid = u32_at(data, 0)?;
    let bytes = u32_at(data, 4)?;
    let addr_len = if v6 { 16 } else { 4 };
    let daddr = ip_at(data, 8, v6)?;
    let saddr = ip_at(data, 8 + addr_len, v6)?;
    let ports = 8 + 2 * addr_len;
    let dport = port_at(data, ports)?;
    let sport = port_at(data, ports + 2)?;
    let dest = SocketAddr::new(daddr, dport);
    let source = SocketAddr::new(saddr, sport);
    let (local, remote) = if sent { (source, dest) } else { (dest, source) };
    Some(EtwEvent::Net {
        pid,
        protocol,
        sent,
        local,
        remote,
        bytes,
    })
}

fn ip_at(data: &[u8], offset: usize, v6: bool) -> Option<IpAddr> {
    if v6 {
        let bytes: [u8; 16] = data.get(offset..offset + 16)?.try_into().ok()?;
        Some(IpAddr::V6(Ipv6Addr::from(bytes)))
    } else {
        let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
        Some(IpAddr::V4(Ipv4Addr::from(bytes)))
    }
}

fn parse_file(
    id: u16,
    version: u8,
    header_pid: u32,
    wide_ptr: bool,
    data: &[u8],
) -> Option<EtwEvent> {
    let write = match id {
        15 => false,
        16 => true,
        _ => return None,
    };
    let ptr = if wide_ptr { 8 } else { 4 };
    let size_offset = match version {
        0 => 8 + 3 * ptr + ptr,
        _ => 8 + 3 * ptr + 4,
    };
    // Version 0 has Irp, ThreadId, FileObject, FileKey (four pointers); version 1 has Irp,
    // FileObject, FileKey (three pointers) and a 32-bit IssuingThreadId.
    let bytes = u32_at(data, size_offset)?;
    Some(EtwEvent::Disk {
        pid: header_pid,
        write,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4_payload(
        pid: u32,
        size: u32,
        daddr: [u8; 4],
        saddr: [u8; 4],
        dport: u16,
        sport: u16,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&pid.to_le_bytes());
        data.extend_from_slice(&size.to_le_bytes());
        data.extend_from_slice(&daddr);
        data.extend_from_slice(&saddr);
        data.extend_from_slice(&dport.to_be_bytes());
        data.extend_from_slice(&sport.to_be_bytes());
        data.extend_from_slice(&[0; 16]); // startime, endtime, seqnum, connid
        data
    }

    #[test]
    fn tcp_v4_send_local_is_source() {
        let data = v4_payload(
            4321,
            1500,
            [93, 184, 216, 34],
            [192, 168, 1, 10],
            443,
            50123,
        );
        let event = parse_event(Provider::KernelNetwork, 10, 0, 4, true, &data);
        assert_eq!(
            event,
            Some(EtwEvent::Net {
                pid: 4321,
                protocol: NetProtocol::Tcp,
                sent: true,
                local: "192.168.1.10:50123".parse().unwrap(),
                remote: "93.184.216.34:443".parse().unwrap(),
                bytes: 1500,
            })
        );
    }

    #[test]
    fn tcp_v4_recv_swaps_endpoints() {
        let data = v4_payload(77, 64, [192, 168, 1, 10], [93, 184, 216, 34], 50123, 443);
        let Some(EtwEvent::Net {
            local,
            remote,
            sent,
            ..
        }) = parse_event(Provider::KernelNetwork, 11, 0, 4, true, &data)
        else {
            panic!("not parsed");
        };
        assert!(!sent);
        assert_eq!(local, "192.168.1.10:50123".parse().unwrap());
        assert_eq!(remote, "93.184.216.34:443".parse().unwrap());
    }

    #[test]
    fn udp_v6_recv() {
        let mut data = Vec::new();
        data.extend_from_slice(&900u32.to_le_bytes());
        data.extend_from_slice(&512u32.to_le_bytes());
        let daddr: Ipv6Addr = "fe80::1".parse().unwrap();
        let saddr: Ipv6Addr = "2001:db8::5".parse().unwrap();
        data.extend_from_slice(&daddr.octets());
        data.extend_from_slice(&saddr.octets());
        data.extend_from_slice(&5353u16.to_be_bytes());
        data.extend_from_slice(&53u16.to_be_bytes());
        data.extend_from_slice(&[0; 8]);
        let Some(EtwEvent::Net {
            pid,
            protocol,
            local,
            remote,
            bytes,
            ..
        }) = parse_event(Provider::KernelNetwork, 59, 0, 0, true, &data)
        else {
            panic!("not parsed");
        };
        assert_eq!((pid, bytes, protocol), (900, 512, NetProtocol::Udp));
        assert_eq!(local, SocketAddr::new(IpAddr::V6(daddr), 5353));
        assert_eq!(remote, SocketAddr::new(IpAddr::V6(saddr), 53));
    }

    #[test]
    fn short_and_unknown_payloads_are_rejected() {
        assert_eq!(
            parse_event(Provider::KernelNetwork, 10, 0, 0, true, &[0; 10]),
            None
        );
        assert_eq!(
            parse_event(Provider::KernelNetwork, 12, 0, 0, true, &[0; 64]),
            None
        );
        assert_eq!(
            parse_event(Provider::KernelFile, 15, 0, 1, true, &[0; 20]),
            None
        );
        assert_eq!(
            parse_event(Provider::KernelFile, 17, 0, 1, true, &[0; 64]),
            None
        );
    }

    fn file_payload(version: u8, wide: bool, size: u32) -> Vec<u8> {
        let ptr = if wide { 8 } else { 4 };
        let mut data = vec![0u8; 8]; // ByteOffset
        let pointers = if version == 0 { 4 } else { 3 };
        data.extend(std::iter::repeat_n(0xAB, pointers * ptr));
        if version != 0 {
            data.extend_from_slice(&1234u32.to_le_bytes()); // IssuingThreadId
        }
        data.extend_from_slice(&size.to_le_bytes());
        data.extend_from_slice(&[0; 8]); // IOFlags (+ ExtraFlags)
        data
    }

    #[test]
    fn file_read_write_versions_and_pointer_sizes() {
        for version in [0u8, 1] {
            for wide in [true, false] {
                let data = file_payload(version, wide, 4096);
                assert_eq!(
                    parse_event(Provider::KernelFile, 15, version, 55, wide, &data),
                    Some(EtwEvent::Disk {
                        pid: 55,
                        write: false,
                        bytes: 4096
                    })
                );
                assert_eq!(
                    parse_event(Provider::KernelFile, 16, version, 56, wide, &data),
                    Some(EtwEvent::Disk {
                        pid: 56,
                        write: true,
                        bytes: 4096
                    })
                );
            }
        }
    }
}
