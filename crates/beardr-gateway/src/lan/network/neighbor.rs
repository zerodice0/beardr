use std::{net::Ipv4Addr, time::Duration};

use anyhow::Result;
use nix::libc;

use super::Mac;

pub(super) async fn resolve(source: Ipv4Addr, index: u32, gateway: Ipv4Addr) -> Option<Mac> {
    tokio::time::timeout(Duration::from_millis(1200), async {
        if let Some(mac) = lookup(index, gateway, true).await? {
            return Ok::<_, anyhow::Error>(Some(mac));
        }
        // An empty UDP datagram to the discard port lets the kernel populate ARP
        // without elevated privileges. There is no application reply to trust.
        let socket = tokio::net::UdpSocket::bind((source, 0)).await?;
        socket.send_to(&[], (gateway, 9)).await?;
        loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Some(mac) = lookup(index, gateway, false).await? {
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
async fn lookup(index: u32, gateway: Ipv4Addr, allow_permanent: bool) -> Result<Option<Mac>> {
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
            return parse_linux(&reply[..len], index, gateway, allow_permanent);
        }
    }
}

#[cfg(target_os = "linux")]
fn parse_linux(
    reply: &[u8],
    index: u32,
    gateway: Ipv4Addr,
    allow_permanent: bool,
) -> Result<Option<Mac>> {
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
    if !(state == libc::NUD_REACHABLE || allow_permanent && state == libc::NUD_PERMANENT) {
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
async fn lookup(index: u32, gateway: Ipv4Addr, _allow_permanent: bool) -> Result<Option<Mac>> {
    tokio::task::spawn_blocking(move || {
        let bytes = arp_table()?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        // XNU exports rmx_expire as signed seconds since the Unix epoch.
        // Treat an out-of-range clock as unverifiable, not as an unexpired entry.
        parse_macos(&bytes, index, gateway, i32::try_from(now.as_secs())?)
    })
    .await?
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

// Darwin's wire layout is explicit so the same parser can be exercised on Linux.
#[cfg(any(test, target_os = "macos"))]
mod darwin {
    pub const HEADER: usize = 92;
    pub const FLAGS: usize = 8;
    pub const ADDRS: usize = 12;
    pub const EXPIRE: usize = 48;
    pub const IPV4: usize = 4;
    pub const LINK_INDEX: usize = 2;
    pub const LINK_NAME: usize = 5;
    pub const LINK_ADDR_LEN: usize = 6;
    pub const LINK_DATA: usize = 8;
    pub const VERSION: u8 = 5;
    pub const UP: i32 = 1;
    pub const REJECT: i32 = 8;
    pub const PROXY: i32 = 0x0800_0000;
    pub const DST_AND_GATEWAY: i32 = 3;
    pub const AF_LINK: u8 = 18;
}

#[cfg(target_os = "macos")]
const _: () = {
    use std::mem::{offset_of, size_of};

    use darwin::*;
    use libc::{rt_metrics, rt_msghdr, sockaddr_dl, sockaddr_in};
    assert!(HEADER == size_of::<rt_msghdr>());
    assert!(FLAGS == offset_of!(rt_msghdr, rtm_flags));
    assert!(ADDRS == offset_of!(rt_msghdr, rtm_addrs));
    assert!(EXPIRE == offset_of!(rt_msghdr, rtm_rmx) + offset_of!(rt_metrics, rmx_expire));
    assert!(IPV4 == offset_of!(sockaddr_in, sin_addr));
    assert!(LINK_INDEX == offset_of!(sockaddr_dl, sdl_index));
    assert!(LINK_NAME == offset_of!(sockaddr_dl, sdl_nlen));
    assert!(LINK_ADDR_LEN == offset_of!(sockaddr_dl, sdl_alen));
    assert!(LINK_DATA == offset_of!(sockaddr_dl, sdl_data));
    assert!(VERSION as i32 == libc::RTM_VERSION && AF_LINK as i32 == libc::AF_LINK);
    assert!(UP == libc::RTF_UP && REJECT == libc::RTF_REJECT && PROXY == libc::RTF_PROXY);
    assert!(DST_AND_GATEWAY == (libc::RTA_DST | libc::RTA_GATEWAY));
};

#[cfg(any(test, target_os = "macos"))]
fn parse_macos(mut bytes: &[u8], index: u32, gateway: Ipv4Addr, now: i32) -> Result<Option<Mac>> {
    use anyhow::{ensure, Context};
    use darwin::*;

    let mut found = None;
    while !bytes.is_empty() {
        ensure!(bytes.len() >= HEADER, "short IPv4 neighbor route");
        let length = usize::from(u16::from_ne_bytes(bytes[..2].try_into()?));
        ensure!(
            (HEADER..=bytes.len()).contains(&length),
            "truncated IPv4 neighbor route"
        );
        let (message, rest) = bytes.split_at(length);
        bytes = rest;
        ensure!(
            message[2] == VERSION,
            "unrecognized routing message version"
        );
        let word = |offset| i32::from_ne_bytes(message[offset..offset + 4].try_into().unwrap());
        let flags = word(FLAGS);
        if flags & (REJECT | PROXY) != 0 || flags & UP == 0 {
            continue;
        }
        let addrs = word(ADDRS);
        if addrs & DST_AND_GATEWAY != DST_AND_GATEWAY {
            continue;
        }
        let expires = word(EXPIRE);
        // Zero denotes a permanent ARP entry; incomplete entries still need a valid MAC.
        if expires != 0 && expires <= now {
            continue;
        }
        // RTAX_DST and RTAX_GATEWAY are the first two slots. Darwin's routing
        // socket aligns each sockaddr to sizeof(uint32_t), including on arm64.
        let fields = &message[HEADER..];
        let dst_len = usize::from(
            *fields
                .first()
                .context("missing IPv4 neighbor destination")?,
        );
        let dst = fields
            .get(..dst_len)
            .context("truncated IPv4 neighbor destination")?;
        if dst.get(1) != Some(&(libc::AF_INET as u8))
            || dst.get(IPV4..IPV4 + 4) != Some(&gateway.octets())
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
        if link.get(1) != Some(&AF_LINK) || link.get(LINK_ADDR_LEN) != Some(&6) {
            continue;
        }
        let link_index = u16::from_ne_bytes(link[LINK_INDEX..LINK_INDEX + 2].try_into()?);
        if u32::from(link_index) != index {
            continue;
        }
        let start = LINK_DATA + usize::from(link[LINK_NAME]);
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

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: u32 = 7;
    const GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 42, 1);
    const MAC: Mac = [2, 3, 4, 5, 6, 7];
    const INVALID_MACS: [Mac; 2] = [[0; 6], [1, 2, 3, 4, 5, 6]];

    #[cfg(target_os = "linux")]
    fn linux_neighbor(state: u16, index: u32, mac: Mac) -> Vec<u8> {
        let mut reply = vec![0; 48];
        reply[..4].copy_from_slice(&48_u32.to_ne_bytes());
        reply[4..6].copy_from_slice(&libc::RTM_NEWNEIGH.to_ne_bytes());
        reply[8..12].copy_from_slice(&1_u32.to_ne_bytes());
        reply[16] = libc::AF_INET as u8;
        reply[20..24].copy_from_slice(&index.to_ne_bytes());
        reply[24..26].copy_from_slice(&state.to_ne_bytes());
        reply[28..32].copy_from_slice(&[8_u16.to_ne_bytes(), libc::NDA_DST.to_ne_bytes()].concat());
        reply[32..36].copy_from_slice(&GATEWAY.octets());
        reply[36..40]
            .copy_from_slice(&[10_u16.to_ne_bytes(), libc::NDA_LLADDR.to_ne_bytes()].concat());
        reply[40..46].copy_from_slice(&mac);
        reply
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_reply_requires_reachability_and_a_valid_mac() {
        let parse = |reply: &[u8], permanent| parse_linux(reply, INDEX, GATEWAY, permanent);
        let reply = |state| linux_neighbor(state, INDEX, MAC);
        assert_eq!(
            parse(&reply(libc::NUD_REACHABLE), false).unwrap(),
            Some(MAC)
        );
        assert_eq!(parse(&reply(libc::NUD_PERMANENT), true).unwrap(), Some(MAC));
        assert_eq!(parse(&reply(libc::NUD_PERMANENT), false).unwrap(), None);
        for state in [
            libc::NUD_STALE,
            libc::NUD_DELAY,
            libc::NUD_PROBE,
            libc::NUD_FAILED,
        ] {
            assert_eq!(parse(&reply(state), true).unwrap(), None);
        }
        assert!(parse(&linux_neighbor(libc::NUD_REACHABLE, INDEX + 1, MAC), true).is_err());
        for mac in INVALID_MACS {
            assert_eq!(
                parse(&linux_neighbor(libc::NUD_REACHABLE, INDEX, mac), true).unwrap(),
                None
            );
        }
        let mut error = reply(libc::NUD_REACHABLE);
        error[4..6].copy_from_slice(&(libc::NLMSG_ERROR as u16).to_ne_bytes());
        error[16..20].copy_from_slice(&(-libc::ENOENT).to_ne_bytes());
        assert_eq!(parse(&error, true).unwrap(), None);
        error[16..20].copy_from_slice(&(-libc::EIO).to_ne_bytes());
        assert!(parse(&error, true).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netlink_reply_rejects_duplicate_and_truncated_attributes() {
        let parse = |reply: &[u8]| parse_linux(reply, INDEX, GATEWAY, true);
        let mut reply = linux_neighbor(libc::NUD_REACHABLE, INDEX, MAC);
        let malformed = &mut reply[..45];
        assert!(parse(malformed).is_err());
        malformed[..4].copy_from_slice(&45_u32.to_ne_bytes());
        assert!(parse(malformed).is_err());
        reply.extend_from_within(36..48);
        reply[..4].copy_from_slice(&60_u32.to_ne_bytes());
        assert!(parse(&reply).is_err());
    }

    fn darwin_neighbor(index: u16, expires: i32, mac: Mac) -> Vec<u8> {
        // 92-byte rt_msghdr; a 13-byte IPv4 sockaddr and a 17-byte named
        // link sockaddr start at offsets 92 and 108, on 4-byte boundaries.
        let mut reply = vec![0; 128];
        reply[..2].copy_from_slice(&128_u16.to_ne_bytes());
        reply[2] = 5;
        reply[8..12].copy_from_slice(&1_i32.to_ne_bytes());
        reply[12..16].copy_from_slice(&3_i32.to_ne_bytes());
        reply[48..52].copy_from_slice(&expires.to_ne_bytes());
        reply[92..94].copy_from_slice(&[13, 2]);
        reply[96..100].copy_from_slice(&GATEWAY.octets());
        reply[108..110].copy_from_slice(&[17, 18]);
        reply[110..112].copy_from_slice(&index.to_ne_bytes());
        reply[113..115].copy_from_slice(&[3, 6]);
        reply[116..119].copy_from_slice(b"en0");
        reply[119..125].copy_from_slice(&mac);
        reply
    }

    #[test]
    fn darwin_reply_honors_sockaddr_alignment_index_and_expiration() {
        let now = 1000;
        let parse = |reply: &[u8]| parse_macos(reply, INDEX, GATEWAY, now);
        let reply = |expires, mac| darwin_neighbor(INDEX as u16, expires, mac);
        assert_eq!(parse(&reply(now + 1, MAC)).unwrap(), Some(MAC));
        assert_eq!(parse(&reply(0, MAC)).unwrap(), Some(MAC));
        assert_eq!(parse(&reply(now, MAC)).unwrap(), None);
        assert_eq!(parse(&reply(now - 1, MAC)).unwrap(), None);
        assert_eq!(
            parse(&darwin_neighbor(INDEX as u16 + 1, 0, MAC)).unwrap(),
            None
        );
        for mac in INVALID_MACS {
            assert_eq!(parse(&reply(0, mac)).unwrap(), None);
        }
        let mut ambiguous = reply(now + 1, MAC);
        ambiguous.extend(reply(now + 1, [2, 3, 4, 5, 6, 8]));
        assert!(parse(&ambiguous).is_err());
        let mut truncated = reply(0, MAC);
        truncated.truncate(124);
        assert!(parse(&truncated).is_err());
        truncated[..2].copy_from_slice(&124_u16.to_ne_bytes());
        assert!(parse(&truncated).is_err());
    }
}
