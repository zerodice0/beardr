use std::os::fd::{AsRawFd, OwnedFd};

use anyhow::{ensure, Result};
use nix::{libc, sys::socket};
use tokio::io::unix::AsyncFd;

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

    pub async fn changed(&self) -> Result<()> {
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
            if kernel && relevant(&bytes[..len])? {
                return Ok(());
            }
            // Recheck periodic snapshots and allow accept/renewal to run amid unrelated traffic.
            tokio::task::yield_now().await;
        }
    }
}

#[cfg(target_os = "linux")]
fn relevant(mut messages: &[u8]) -> Result<bool> {
    const HEADER: usize = 16;
    let mut changed = false;
    while !messages.is_empty() {
        ensure!(messages.len() >= HEADER, "short netlink header");
        let len = u32::from_ne_bytes(messages[..4].try_into().unwrap()) as usize;
        ensure!(
            (HEADER..=messages.len()).contains(&len),
            "invalid netlink message length"
        );
        let kind = u16::from_ne_bytes(messages[4..6].try_into().unwrap());
        match kind {
            libc::RTM_NEWLINK | libc::RTM_DELLINK | libc::RTM_NEWADDR | libc::RTM_DELADDR => {
                changed = true;
            }
            libc::RTM_NEWROUTE | libc::RTM_DELROUTE => {
                // struct rtmsg begins with family and destination prefix length.
                ensure!(len >= HEADER + 12, "short netlink route");
                if messages[HEADER] == libc::AF_INET as u8 && messages[HEADER + 1] == 0 {
                    changed = true;
                }
            }
            kind if i32::from(kind) == libc::NLMSG_OVERRUN
                || i32::from(kind) == libc::NLMSG_ERROR =>
            {
                anyhow::bail!("netlink monitoring failed");
            }
            _ => (),
        }
        messages = &messages[len.next_multiple_of(4).min(messages.len())..];
    }
    Ok(changed)
}

#[cfg(target_os = "macos")]
fn relevant(message: &[u8]) -> Result<bool> {
    ensure!(message.len() >= 4, "short routing socket header");
    let len = u16::from_ne_bytes(message[..2].try_into().unwrap()) as usize;
    ensure!(
        len == message.len() && message[2] == libc::RTM_VERSION as u8,
        "invalid routing socket message"
    );
    match i32::from(message[3]) {
        libc::RTM_IFINFO | libc::RTM_IFINFO2 | libc::RTM_NEWADDR | libc::RTM_DELADDR => Ok(true),
        libc::RTM_ADD | libc::RTM_DELETE | libc::RTM_CHANGE => {
            use std::mem::{offset_of, size_of};
            const HEADER: usize = size_of::<libc::rt_msghdr>();
            const ADDRS: usize = offset_of!(libc::rt_msghdr, rtm_addrs);
            const ERROR: usize = offset_of!(libc::rt_msghdr, rtm_errno);
            ensure!(len >= HEADER, "short routing socket route");
            let addrs = i32::from_ne_bytes(message[ADDRS..ADDRS + 4].try_into().unwrap());
            let errno = i32::from_ne_bytes(message[ERROR..ERROR + 4].try_into().unwrap());
            // The first sockaddr is the destination when RTA_DST is set.
            if errno != 0 || addrs & libc::RTA_DST == 0 {
                return Ok(false);
            }
            let destination = &message[HEADER..];
            ensure!(destination.len() >= 2, "short routing socket destination");
            if destination[1] != libc::AF_INET as u8 {
                return Ok(false);
            }
            ensure!(
                destination[0] >= 8 && usize::from(destination[0]) <= destination.len(),
                "invalid IPv4 route destination"
            );
            Ok(destination[4..8] == [0; 4])
        }
        _ => Ok(false),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn link_and_default_route_events_trigger_but_unrelated_routes_do_not() {
        let message = |kind: u16, prefix| {
            let mut bytes = [0; 28];
            bytes[..4].copy_from_slice(&28_u32.to_ne_bytes());
            bytes[4..6].copy_from_slice(&kind.to_ne_bytes());
            bytes[16] = libc::AF_INET as u8;
            bytes[17] = prefix;
            bytes
        };
        for kind in [libc::RTM_NEWROUTE, libc::RTM_DELROUTE] {
            assert!(relevant(&message(kind, 0)).unwrap());
            assert!(!relevant(&message(kind, 24)).unwrap());
        }
        assert!(relevant(&message(libc::RTM_DELLINK, 0)).unwrap());
        assert!(relevant(&message(libc::RTM_DELADDR, 0)).unwrap());
        assert!(relevant(&[0; 10]).is_err());
    }
}
