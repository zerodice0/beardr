use std::{net::Ipv4Addr, time::Duration};

use anyhow::Result;
use nix::libc;

use super::Mac;

pub(super) async fn resolve(source: Ipv4Addr, index: u32, gateway: Ipv4Addr) -> Option<Mac> {
    tokio::time::timeout(Duration::from_millis(1200), async {
        if let Some(mac) = lookup(index, gateway).await? {
            return Ok::<_, anyhow::Error>(Some(mac));
        }
        // An empty UDP datagram to the discard port lets the kernel populate ARP
        // without elevated privileges. There is no application reply to trust.
        let socket = tokio::net::UdpSocket::bind((source, 0)).await?;
        socket.send_to(&[], (gateway, 9)).await?;
        loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Some(mac) = lookup(index, gateway).await? {
                return Ok(Some(mac));
            }
        }
    })
    .await
    .ok()
    .and_then(Result::ok)
    .flatten()
}

#[cfg(target_os = "linux")]
async fn lookup(index: u32, gateway: Ipv4Addr) -> Result<Option<Mac>> {
    use std::os::fd::AsRawFd;

    use anyhow::ensure;
    use nix::sys::socket::{self, AddressFamily, MsgFlags, NetlinkAddr, SockFlag, SockType};
    use tokio::io::unix::AsyncFd;

    let fd = socket::socket(
        AddressFamily::Netlink,
        SockType::Raw,
        SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
        socket::SockProtocol::NetlinkRoute,
    )?;
    let kernel = NetlinkAddr::new(0, 0);
    socket::bind(fd.as_raw_fd(), &kernel)?;
    let mut request = [0; 36];
    // nlmsghdr (16 bytes), ndmsg (12 bytes), NDA_DST attribute (8 bytes).
    request[..4].copy_from_slice(&36_u32.to_ne_bytes());
    request[4..6].copy_from_slice(&libc::RTM_GETNEIGH.to_ne_bytes());
    request[6..8].copy_from_slice(&(libc::NLM_F_REQUEST as u16).to_ne_bytes());
    request[8..12].copy_from_slice(&1_u32.to_ne_bytes());
    request[16] = libc::AF_INET as u8;
    request[20..24].copy_from_slice(&index.to_ne_bytes());
    request[28..30].copy_from_slice(&8_u16.to_ne_bytes());
    request[30..32].copy_from_slice(&libc::NDA_DST.to_ne_bytes());
    request[32..36].copy_from_slice(&gateway.octets());
    ensure!(
        socket::sendto(fd.as_raw_fd(), &request, &kernel, MsgFlags::empty())? == request.len(),
        "incomplete IPv4 neighbor query"
    );
    // SAFETY: the owned socket cannot be closed or replaced while registered.
    let fd = unsafe { AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE) }
        .map_err(|error| error.into_parts().1)?;
    let mut reply = [0; 4096];
    loop {
        let (len, sender) = fd
            .async_io(tokio::io::Interest::READABLE, |fd| {
                socket::recvfrom::<NetlinkAddr>(fd.as_raw_fd(), &mut reply).map_err(Into::into)
            })
            .await?;
        if sender.is_some_and(|source| source.pid() == 0) {
            return parse_linux(&reply[..len], index, gateway);
        }
    }
}

#[cfg(target_os = "linux")]
fn parse_linux(reply: &[u8], index: u32, gateway: Ipv4Addr) -> Result<Option<Mac>> {
    use anyhow::ensure;

    ensure!(reply.len() >= 16, "short IPv4 neighbor response");
    let length = u32::from_ne_bytes(reply[..4].try_into()?) as usize;
    ensure!(
        (16..=reply.len()).contains(&length),
        "truncated IPv4 neighbor response"
    );
    ensure!(
        u32::from_ne_bytes(reply[8..12].try_into()?) == 1,
        "wrong IPv4 neighbor sequence"
    );
    let reply = &reply[..length];
    let kind = u16::from_ne_bytes(reply[4..6].try_into()?);
    if i32::from(kind) == libc::NLMSG_ERROR {
        ensure!(reply.len() >= 20, "short IPv4 neighbor error");
        let error = i32::from_ne_bytes(reply[16..20].try_into()?);
        if error == -libc::ENOENT {
            return Ok(None);
        }
        anyhow::bail!("IPv4 neighbor query failed: {error}");
    }
    ensure!(
        kind == libc::RTM_NEWNEIGH && reply.len() >= 28,
        "unexpected IPv4 neighbor response"
    );
    ensure!(
        reply[16] == libc::AF_INET as u8 && u32::from_ne_bytes(reply[20..24].try_into()?) == index,
        "IPv4 neighbor resolved on a different interface"
    );
    let state = u16::from_ne_bytes(reply[24..26].try_into()?);
    if !matches!(
        state,
        libc::NUD_REACHABLE
            | libc::NUD_STALE
            | libc::NUD_DELAY
            | libc::NUD_PROBE
            | libc::NUD_PERMANENT
    ) {
        return Ok(None);
    }
    let mut fields = &reply[28..];
    let mut destination = None;
    let mut mac = None;
    while !fields.is_empty() {
        ensure!(fields.len() >= 4, "short IPv4 neighbor attribute");
        let length = usize::from(u16::from_ne_bytes(fields[..2].try_into()?));
        ensure!(
            length >= 4 && length.next_multiple_of(4) <= fields.len(),
            "truncated IPv4 neighbor attribute"
        );
        let kind = u16::from_ne_bytes(fields[2..4].try_into()?);
        match kind {
            libc::NDA_DST => {
                ensure!(
                    destination.replace(&fields[4..length]).is_none(),
                    "duplicate IPv4 neighbor address"
                );
            }
            libc::NDA_LLADDR => {
                ensure!(
                    mac.replace(&fields[4..length]).is_none(),
                    "duplicate IPv4 neighbor MAC"
                );
            }
            _ => (),
        }
        fields = &fields[length.next_multiple_of(4)..];
    }
    ensure!(
        destination == Some(gateway.octets().as_slice()),
        "wrong IPv4 neighbor destination"
    );
    Ok(mac
        .and_then(|mac| mac.try_into().ok())
        .filter(super::valid_mac))
}

#[cfg(target_os = "macos")]
async fn lookup(index: u32, gateway: Ipv4Addr) -> Result<Option<Mac>> {
    tokio::task::spawn_blocking(move || parse_macos(&arp_table()?, index, gateway)).await?
}

#[cfg(target_os = "macos")]
fn arp_table() -> Result<Vec<u8>> {
    use anyhow::ensure;

    let mut mib = [
        libc::CTL_NET,
        libc::PF_ROUTE,
        0,
        libc::AF_INET,
        libc::NET_RT_FLAGS,
        libc::RTF_LLINFO,
    ];
    let mut len = 0;
    // SAFETY: the MIB has six elements and a null output buffer requests the length only.
    nix::errno::Errno::result(unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as _,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    })?;
    ensure!(len <= 8 * 1024 * 1024, "IPv4 neighbor table is too large");
    let mut bytes = vec![0; len];
    if len != 0 {
        // SAFETY: the buffer is writable and has the supplied length; this is a read-only query.
        nix::errno::Errno::result(unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as _,
                bytes.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        })?;
        ensure!(len <= bytes.len(), "truncated IPv4 neighbor table");
        bytes.truncate(len);
    }
    Ok(bytes)
}

#[cfg(target_os = "macos")]
fn parse_macos(mut bytes: &[u8], index: u32, gateway: Ipv4Addr) -> Result<Option<Mac>> {
    use std::mem::{offset_of, size_of};

    use anyhow::{ensure, Context};
    use libc::{rt_msghdr, sockaddr_dl, sockaddr_in};

    let mut found = None;
    while !bytes.is_empty() {
        ensure!(
            bytes.len() >= size_of::<rt_msghdr>(),
            "short IPv4 neighbor route"
        );
        let length = usize::from(u16::from_ne_bytes(bytes[..2].try_into()?));
        ensure!(
            (size_of::<rt_msghdr>()..=bytes.len()).contains(&length),
            "truncated IPv4 neighbor route"
        );
        let (message, rest) = bytes.split_at(length);
        bytes = rest;
        ensure!(
            i32::from(message[2]) == libc::RTM_VERSION,
            "unrecognized routing message version"
        );
        let word = |offset| i32::from_ne_bytes(message[offset..offset + 4].try_into().unwrap());
        let flags = word(offset_of!(rt_msghdr, rtm_flags));
        if flags & (libc::RTF_REJECT | libc::RTF_PROXY) != 0 || flags & libc::RTF_UP == 0 {
            continue;
        }
        let addrs = word(offset_of!(rt_msghdr, rtm_addrs));
        if addrs & (libc::RTA_DST | libc::RTA_GATEWAY) != (libc::RTA_DST | libc::RTA_GATEWAY) {
            continue;
        }
        // RTAX_DST and RTAX_GATEWAY are the first two slots. Darwin's routing
        // socket aligns each sockaddr to sizeof(uint32_t), including on arm64.
        let fields = &message[size_of::<rt_msghdr>()..];
        let dst_len = usize::from(
            *fields
                .first()
                .context("missing IPv4 neighbor destination")?,
        );
        let dst = fields
            .get(..dst_len)
            .context("truncated IPv4 neighbor destination")?;
        let ip = offset_of!(sockaddr_in, sin_addr);
        if dst.get(1) != Some(&(libc::AF_INET as u8))
            || dst.get(ip..ip + 4) != Some(&gateway.octets())
        {
            continue;
        }
        let link = fields
            .get(dst_len.next_multiple_of(4)..)
            .context("missing IPv4 neighbor MAC")?;
        let link_len = usize::from(*link.first().context("missing IPv4 neighbor link address")?);
        let link = link
            .get(..link_len)
            .context("truncated IPv4 neighbor link address")?;
        let idx = offset_of!(sockaddr_dl, sdl_index);
        let addr_len = offset_of!(sockaddr_dl, sdl_alen);
        if link.get(1) != Some(&(libc::AF_LINK as u8)) || link.get(addr_len) != Some(&6) {
            continue;
        }
        let link_index = u16::from_ne_bytes(link[idx..idx + 2].try_into()?);
        if u32::from(link_index) != index {
            continue;
        }
        let start = offset_of!(sockaddr_dl, sdl_data)
            + usize::from(link[offset_of!(sockaddr_dl, sdl_nlen)]);
        let mac: Mac = link
            .get(start..start + 6)
            .context("truncated IPv4 neighbor MAC")?
            .try_into()?;
        if super::valid_mac(&mac) {
            ensure!(
                found.is_none_or(|previous| previous == mac),
                "ambiguous IPv4 neighbor MAC"
            );
            found = Some(mac);
        }
    }
    Ok(found)
}
