use std::{
    mem::{offset_of, size_of},
    net::Ipv4Addr,
    os::fd::{AsRawFd, OwnedFd},
};

use anyhow::{ensure, Result};
use nix::{libc, sys::socket};
use tokio::io::unix::AsyncFd;

#[derive(Clone, Copy)]
pub struct Watched {
    index: u32,
    address: Ipv4Addr,
    carrier_flags: u32,
}

impl Watched {
    pub fn new(index: u32, address: Ipv4Addr, flags: u32) -> Self {
        let carrier = libc::IFF_RUNNING as u32;
        #[cfg(target_os = "linux")]
        let carrier = carrier | libc::IFF_LOWER_UP as u32;
        Self {
            index,
            address,
            carrier_flags: flags & carrier,
        }
    }

    fn link(self, index: u32, flags: u32, removed: bool) -> Option<Event> {
        if index != self.index {
            return None;
        }
        Some(
            if removed || flags & libc::IFF_UP as u32 == 0 || self.carrier_flags & !flags != 0 {
                Event::Disconnected
            } else {
                Event::Recheck
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    Recheck,
    Disconnected,
}

pub struct Events(AsyncFd<OwnedFd>);

impl Events {
    pub fn subscribe() -> Result<Self> {
        use socket::{AddressFamily, SockFlag, SockType};
        #[cfg(target_os = "linux")]
        let fd = {
            let fd = socket::socket(
                AddressFamily::Netlink,
                SockType::Raw,
                SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
                socket::SockProtocol::NetlinkRoute,
            )?;
            let groups = libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV4_ROUTE;
            socket::bind(fd.as_raw_fd(), &socket::NetlinkAddr::new(0, groups as u32))?;
            fd
        };
        #[cfg(target_os = "macos")]
        let fd = {
            use nix::fcntl::{fcntl, FcntlArg, FdFlag, OFlag};
            let fd = socket::socket(AddressFamily::Route, SockType::Raw, SockFlag::empty(), None)?;
            fcntl(&fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
            fcntl(&fd, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
            fd
        };
        // SAFETY: the owned socket descriptor cannot change or close while registered.
        let registered =
            unsafe { AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE) };
        Ok(Self(registered.map_err(|error| error.into_parts().1)?))
    }

    pub async fn changed(&self, watched: Watched) -> Result<Event> {
        let mut bytes = vec![0; 64 * 1024];
        loop {
            let mut readable = self.0.readable().await?;
            let result = readable.try_io(|fd| {
                #[cfg(target_os = "linux")]
                {
                    let (len, sender) =
                        socket::recvfrom::<socket::NetlinkAddr>(fd.as_raw_fd(), &mut bytes)?;
                    // Kernel notifications have port ID zero; ignore user-originated messages.
                    Ok((len, sender.is_some_and(|source| source.pid() == 0)))
                }
                #[cfg(target_os = "macos")]
                {
                    let len = socket::recv(fd.as_raw_fd(), &mut bytes, socket::MsgFlags::empty())?;
                    Ok((len, true))
                }
            });
            let Ok(result) = result else { continue };
            let (len, kernel) = result?;
            ensure!(
                len > 0 && len < bytes.len(),
                "incomplete network notification"
            );
            if kernel {
                if let Some(event) = relevant(&bytes[..len], watched)? {
                    return Ok(event);
                }
            }
            // Recheck periodic snapshots and allow accept/renewal to run amid unrelated traffic.
            tokio::task::yield_now().await;
        }
    }
}

#[cfg(target_os = "linux")]
fn relevant(mut messages: &[u8], watched: Watched) -> Result<Option<Event>> {
    const HEADER: usize = size_of::<libc::nlmsghdr>();
    let mut change = None;
    while !messages.is_empty() {
        ensure!(messages.len() >= HEADER, "short netlink header");
        let len = u32::from_ne_bytes(messages[..4].try_into().unwrap()) as usize;
        ensure!(
            (HEADER..=messages.len()).contains(&len),
            "invalid netlink message length"
        );
        let kind = u16::from_ne_bytes(messages[4..6].try_into().unwrap());
        let payload = &messages[HEADER..len];
        let event = match kind {
            libc::RTM_NEWLINK | libc::RTM_DELLINK => {
                const INDEX: usize = offset_of!(libc::ifinfomsg, ifi_index);
                const FLAGS: usize = offset_of!(libc::ifinfomsg, ifi_flags);
                ensure!(
                    payload.len() >= size_of::<libc::ifinfomsg>(),
                    "short netlink link"
                );
                let index = u32::from_ne_bytes(payload[INDEX..INDEX + 4].try_into().unwrap());
                let flags = u32::from_ne_bytes(payload[FLAGS..FLAGS + 4].try_into().unwrap());
                watched.link(index, flags, kind == libc::RTM_DELLINK)
            }
            libc::RTM_NEWADDR | libc::RTM_DELADDR => linux_address(payload, kind, watched)?,
            libc::RTM_NEWROUTE | libc::RTM_DELROUTE => {
                // struct rtmsg begins with family and destination prefix length.
                ensure!(payload.len() >= 12, "short netlink route");
                (payload[0] == libc::AF_INET as u8 && payload[1] == 0).then_some(Event::Recheck)
            }
            kind if i32::from(kind) == libc::NLMSG_OVERRUN
                || i32::from(kind) == libc::NLMSG_ERROR =>
            {
                anyhow::bail!("netlink monitoring failed");
            }
            _ => None,
        };
        change = change.max(event);
        messages = &messages[len.next_multiple_of(4).min(messages.len())..];
    }
    Ok(change)
}

#[cfg(target_os = "linux")]
fn linux_address(payload: &[u8], kind: u16, watched: Watched) -> Result<Option<Event>> {
    const HEADER: usize = size_of::<libc::ifaddrmsg>();
    const INDEX: usize = offset_of!(libc::ifaddrmsg, ifa_index);
    ensure!(payload.len() >= HEADER, "short netlink address");
    let index = u32::from_ne_bytes(payload[INDEX..INDEX + 4].try_into().unwrap());
    if index != watched.index || payload[0] != libc::AF_INET as u8 {
        return Ok(None);
    }
    let mut attributes = &payload[HEADER..];
    let (mut local, mut address) = (None, None);
    while !attributes.is_empty() {
        ensure!(attributes.len() >= 4, "short netlink address attribute");
        let len = usize::from(u16::from_ne_bytes(attributes[..2].try_into().unwrap()));
        ensure!(
            (4..=attributes.len()).contains(&len),
            "invalid netlink attribute length"
        );
        let slot = match u16::from_ne_bytes(attributes[2..4].try_into().unwrap()) {
            libc::IFA_LOCAL => Some(&mut local),
            libc::IFA_ADDRESS => Some(&mut address),
            _ => None,
        };
        if let Some(slot) = slot {
            let bytes: [u8; 4] = attributes[4..len].try_into()?;
            *slot = Some(Ipv4Addr::from(bytes));
        }
        attributes = &attributes[len.next_multiple_of(4).min(attributes.len())..];
    }
    // On point-to-point links IFA_ADDRESS can name the peer, not the local address.
    let address = local
        .or(address)
        .ok_or_else(|| anyhow::anyhow!("missing netlink IPv4 address"))?;
    Ok(
        (address == watched.address).then_some(if kind == libc::RTM_DELADDR {
            Event::Disconnected
        } else {
            Event::Recheck
        }),
    )
}

#[cfg(target_os = "macos")]
fn relevant(message: &[u8], watched: Watched) -> Result<Option<Event>> {
    ensure!(message.len() >= 4, "short routing socket header");
    let len = u16::from_ne_bytes(message[..2].try_into().unwrap()) as usize;
    ensure!(
        len == message.len() && message[2] == libc::RTM_VERSION as u8,
        "invalid routing socket message"
    );
    let kind = i32::from(message[3]);
    match kind {
        libc::RTM_IFINFO | libc::RTM_IFINFO2 => {
            let (index, flags) = if kind == libc::RTM_IFINFO {
                (
                    offset_of!(libc::if_msghdr, ifm_index),
                    offset_of!(libc::if_msghdr, ifm_flags),
                )
            } else {
                (
                    offset_of!(libc::if_msghdr2, ifm_index),
                    offset_of!(libc::if_msghdr2, ifm_flags),
                )
            };
            ensure!(
                len >= (index + 2).max(flags + 4),
                "short routing socket link"
            );
            let index = u16::from_ne_bytes(message[index..index + 2].try_into().unwrap());
            let flags = u32::from_ne_bytes(message[flags..flags + 4].try_into().unwrap());
            Ok(watched.link(index.into(), flags, false))
        }
        libc::RTM_NEWADDR | libc::RTM_DELADDR => mac_address(message, kind, watched),
        libc::RTM_ADD | libc::RTM_DELETE | libc::RTM_CHANGE => {
            const HEADER: usize = size_of::<libc::rt_msghdr>();
            const ADDRS: usize = offset_of!(libc::rt_msghdr, rtm_addrs);
            const ERROR: usize = offset_of!(libc::rt_msghdr, rtm_errno);
            ensure!(len >= HEADER, "short routing socket route");
            let addrs = i32::from_ne_bytes(message[ADDRS..ADDRS + 4].try_into().unwrap());
            let errno = i32::from_ne_bytes(message[ERROR..ERROR + 4].try_into().unwrap());
            // The first sockaddr is the destination when RTA_DST is set.
            if errno != 0 || addrs & libc::RTA_DST == 0 {
                return Ok(None);
            }
            let destination = &message[HEADER..];
            ensure!(destination.len() >= 2, "short routing socket destination");
            if destination[1] != libc::AF_INET as u8 {
                return Ok(None);
            }
            ensure!(
                destination[0] >= 8 && usize::from(destination[0]) <= destination.len(),
                "invalid IPv4 route destination"
            );
            Ok((destination[4..8] == [0; 4]).then_some(Event::Recheck))
        }
        _ => Ok(None),
    }
}

#[cfg(target_os = "macos")]
fn mac_address(message: &[u8], kind: i32, watched: Watched) -> Result<Option<Event>> {
    const HEADER: usize = size_of::<libc::ifa_msghdr>();
    const INDEX: usize = offset_of!(libc::ifa_msghdr, ifam_index);
    const ADDRS: usize = offset_of!(libc::ifa_msghdr, ifam_addrs);
    ensure!(message.len() >= HEADER, "short routing socket address");
    let index = u16::from_ne_bytes(message[INDEX..INDEX + 2].try_into().unwrap());
    let addrs = i32::from_ne_bytes(message[ADDRS..ADDRS + 4].try_into().unwrap());
    if u32::from(index) != watched.index || addrs & libc::RTA_IFA == 0 {
        return Ok(None);
    }
    let mut addresses = &message[HEADER..];
    // Darwin packs the sockaddrs in bit order, each padded to a 32-bit boundary.
    let preceding = (addrs & (libc::RTA_IFA - 1)).count_ones();
    for _ in 0..preceding {
        let len = usize::from(
            *addresses
                .first()
                .ok_or_else(|| anyhow::anyhow!("short routing socket sockaddr"))?,
        );
        let skip = len.max(4).next_multiple_of(4);
        ensure!(
            skip <= addresses.len(),
            "incomplete routing socket sockaddr"
        );
        addresses = &addresses[skip..];
    }
    ensure!(
        addresses.len() >= 2,
        "short routing socket interface address"
    );
    if addresses[1] != libc::AF_INET as u8 {
        return Ok(None);
    }
    ensure!(
        (8..=addresses.len()).contains(&usize::from(addresses[0])),
        "invalid routing socket IPv4 address"
    );
    Ok(
        (addresses[4..8] == watched.address.octets()).then_some(if kind == libc::RTM_DELADDR {
            Event::Disconnected
        } else {
            Event::Recheck
        }),
    )
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    const UP: u32 = (libc::IFF_UP | libc::IFF_RUNNING | libc::IFF_LOWER_UP) as u32;
    const ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 2);
    const OTHER: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 3);

    fn message(kind: u16, payload: &[u8]) -> Vec<u8> {
        let len = 16 + payload.len();
        let mut bytes = vec![0; len.next_multiple_of(4)];
        bytes[..4].copy_from_slice(&(len as u32).to_ne_bytes());
        bytes[4..6].copy_from_slice(&kind.to_ne_bytes());
        bytes[16..len].copy_from_slice(payload);
        bytes
    }

    #[test]
    fn default_route_events_trigger_but_unrelated_routes_do_not() {
        let watched = Watched::new(2, ADDRESS, UP);
        let mut route = [0; 12];
        route[0] = libc::AF_INET as u8;
        for kind in [libc::RTM_NEWROUTE, libc::RTM_DELROUTE] {
            route[1] = 0;
            assert_eq!(
                relevant(&message(kind, &route), watched).unwrap(),
                Some(Event::Recheck)
            );
            route[1] = 24;
            assert_eq!(relevant(&message(kind, &route), watched).unwrap(), None);
        }
        assert!(relevant(&[0; 10], watched).is_err());
    }

    #[test]
    fn watched_link_loss_survives_a_recovery_in_the_same_datagram() {
        let watched = Watched::new(2, ADDRESS, UP);
        let link = |kind, index: u32, flags: u32| {
            let mut payload = [0; 16];
            payload[4..8].copy_from_slice(&index.to_ne_bytes());
            payload[8..12].copy_from_slice(&flags.to_ne_bytes());
            message(kind, &payload)
        };
        let recovery = link(libc::RTM_NEWLINK, 2, UP);
        assert_eq!(relevant(&recovery, watched).unwrap(), Some(Event::Recheck));
        assert_eq!(
            relevant(&link(libc::RTM_NEWLINK, 3, 0), watched).unwrap(),
            None
        );
        for flag in [libc::IFF_UP, libc::IFF_RUNNING, libc::IFF_LOWER_UP] {
            let burst = [
                link(libc::RTM_NEWLINK, 2, UP & !(flag as u32)),
                recovery.clone(),
            ]
            .concat();
            assert_eq!(
                relevant(&burst, watched).unwrap(),
                Some(Event::Disconnected)
            );
        }
        assert_eq!(
            relevant(&link(libc::RTM_DELLINK, 2, UP), watched).unwrap(),
            Some(Event::Disconnected)
        );
        let overflow = [recovery, message(libc::NLMSG_OVERRUN as u16, &[])].concat();
        assert!(relevant(&overflow, watched).is_err());
    }

    #[test]
    fn only_deleting_the_watched_local_ipv4_disconnects() {
        let watched = Watched::new(2, ADDRESS, UP);
        let address = |kind, index: u32, local: Ipv4Addr, peer: Ipv4Addr| {
            let mut payload = vec![libc::AF_INET as u8, 24, 0, 0];
            payload.extend(index.to_ne_bytes());
            for (kind, value) in [(libc::IFA_ADDRESS, peer), (libc::IFA_LOCAL, local)] {
                payload.extend(8_u16.to_ne_bytes());
                payload.extend(kind.to_ne_bytes());
                payload.extend(value.octets());
            }
            relevant(&message(kind, &payload), watched).unwrap()
        };
        assert_eq!(
            address(libc::RTM_DELADDR, 2, ADDRESS, OTHER),
            Some(Event::Disconnected)
        );
        assert_eq!(
            address(libc::RTM_NEWADDR, 2, ADDRESS, OTHER),
            Some(Event::Recheck)
        );
        assert_eq!(address(libc::RTM_DELADDR, 2, OTHER, ADDRESS), None);
        assert_eq!(address(libc::RTM_DELADDR, 3, ADDRESS, OTHER), None);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mac_tests {
    use super::*;

    #[test]
    fn watched_link_and_address_loss_ignore_unrelated_interfaces() {
        let address = Ipv4Addr::new(192, 168, 0, 2);
        let up = (libc::IFF_UP | libc::IFF_RUNNING) as u32;
        let watched = Watched::new(2, address, up);
        let header = |bytes: &mut [u8], kind: i32| {
            let len = bytes.len() as u16;
            bytes[..2].copy_from_slice(&len.to_ne_bytes());
            bytes[2] = libc::RTM_VERSION as u8;
            bytes[3] = kind as u8;
        };
        let link = |index: u16, flags: u32| {
            let mut bytes = vec![0; size_of::<libc::if_msghdr>()];
            header(&mut bytes, libc::RTM_IFINFO);
            let at = offset_of!(libc::if_msghdr, ifm_index);
            bytes[at..at + 2].copy_from_slice(&index.to_ne_bytes());
            let at = offset_of!(libc::if_msghdr, ifm_flags);
            bytes[at..at + 4].copy_from_slice(&flags.to_ne_bytes());
            relevant(&bytes, watched).unwrap()
        };
        assert_eq!(link(2, libc::IFF_UP as u32), Some(Event::Disconnected));
        assert_eq!(link(2, up), Some(Event::Recheck));
        assert_eq!(link(3, 0), None);

        let deleted_address = |index: u16, address: Ipv4Addr| {
            let base = size_of::<libc::ifa_msghdr>();
            let mut bytes = vec![0; base + 8 + 16];
            header(&mut bytes, libc::RTM_DELADDR);
            let at = offset_of!(libc::ifa_msghdr, ifam_index);
            bytes[at..at + 2].copy_from_slice(&index.to_ne_bytes());
            let at = offset_of!(libc::ifa_msghdr, ifam_addrs);
            bytes[at..at + 4].copy_from_slice(&(libc::RTA_NETMASK | libc::RTA_IFA).to_ne_bytes());
            // A short netmask is followed by the full interface sockaddr.
            bytes[base] = 7;
            bytes[base + 8] = 16;
            bytes[base + 9] = libc::AF_INET as u8;
            bytes[base + 12..base + 16].copy_from_slice(&address.octets());
            relevant(&bytes, watched).unwrap()
        };
        assert_eq!(deleted_address(2, address), Some(Event::Disconnected));
        assert_eq!(deleted_address(3, address), None);
        assert_eq!(deleted_address(2, Ipv4Addr::LOCALHOST), None);
    }
}
