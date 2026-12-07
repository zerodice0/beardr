mod events;
mod neighbor;
pub use events::{Event, Events, Watched};

use std::{collections::BTreeSet, net::Ipv4Addr, time::Duration};

#[cfg(any(test, target_os = "macos"))]
use anyhow::Context;
use anyhow::{ensure, Result};
use futures_util::FutureExt;
use nix::{
    ifaddrs::getifaddrs,
    net::if_::{if_nametoindex, InterfaceFlags},
};

use super::{restart::Identity, OffReason};

pub(super) type Mac = [u8; 6];

pub(super) fn valid_mac(mac: &Mac) -> bool {
    *mac != [0; 6] && mac[0] & 1 == 0
}

const DEBOUNCE: Duration = Duration::from_millis(200);
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(1);
#[cfg(target_os = "linux")]
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
// Routing socket notifications are the primary mechanism. Avoid spawning netstat every second.
#[cfg(target_os = "macos")]
const CHECK_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Interface {
    name: String,
    index: u32,
    flags: i64,
    netmask: Option<Ipv4Addr>,
}

pub fn private_addresses() -> Result<Vec<Ipv4Addr>> {
    let mut result = BTreeSet::new();
    for entry in getifaddrs()? {
        if let Some(address) = entry
            .address
            .and_then(|addr| addr.as_sockaddr_in().map(|addr| addr.ip()))
        {
            if address.is_private() && entry.flags.contains(InterfaceFlags::IFF_UP) {
                result.insert(address);
            }
        }
    }
    Ok(result.into_iter().collect())
}

fn bound_interface(address: Ipv4Addr) -> Result<Option<Interface>> {
    let mut found = BTreeSet::new();
    for entry in getifaddrs()? {
        if !entry.flags.contains(InterfaceFlags::IFF_UP)
            || entry
                .address
                .and_then(|addr| addr.as_sockaddr_in().map(|addr| addr.ip()))
                != Some(address)
        {
            continue;
        }
        let watched_flags = InterfaceFlags::IFF_UP
            | InterfaceFlags::IFF_RUNNING
            | InterfaceFlags::IFF_LOOPBACK
            | InterfaceFlags::IFF_POINTOPOINT;
        #[cfg(target_os = "linux")]
        let watched_flags = watched_flags | InterfaceFlags::IFF_LOWER_UP;
        let flags = entry.flags & watched_flags;
        let index = if_nametoindex(entry.interface_name.as_str())?;
        found.insert(Interface {
            name: entry.interface_name,
            index,
            flags: i64::from(flags.bits()),
            netmask: entry
                .netmask
                .and_then(|addr| addr.as_sockaddr_in().map(|addr| addr.ip())),
        });
    }
    ensure!(
        found.len() <= 1,
        "LAN address is assigned to more than one active interface"
    );
    Ok(found.pop_first())
}

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    interface: Interface,
    default_routes: BTreeSet<(String, String)>,
}

impl Snapshot {
    pub fn watched(&self, address: Ipv4Addr) -> Watched {
        Watched::new(self.interface.index, address, self.interface.flags as u32)
    }

    fn gateway(&self) -> Option<Ipv4Addr> {
        let (interface, gateway) = self.default_routes.first()?;
        if self.default_routes.len() != 1 || *interface != self.interface.name {
            return None;
        }
        #[cfg(target_os = "linux")]
        let gateway = Ipv4Addr::from(u32::from_str_radix(gateway, 16).ok()?.to_ne_bytes());
        #[cfg(target_os = "macos")]
        let gateway: Ipv4Addr = gateway.parse().ok()?;
        (!gateway.is_unspecified()).then_some(gateway)
    }
}

pub(super) async fn identify(address: Ipv4Addr) -> Result<Option<(Snapshot, Identity)>> {
    let Some(initial) = snapshot(address).await? else {
        return Ok(None);
    };
    let gateway = initial.gateway();
    let mac = if let Some(ip) = gateway {
        neighbor::resolve(address, initial.interface.index, ip).await
    } else {
        None
    };
    ensure!(
        snapshot(address).await?.as_ref() == Some(&initial),
        "LAN network changed while identifying the default gateway"
    );
    let identity = Identity {
        interface: initial.interface.name.clone(),
        netmask: initial.interface.netmask,
        gateway,
        mac,
    };
    Ok(Some((initial, identity)))
}

#[cfg(any(test, target_os = "linux"))]
fn linux_routes(table: &str) -> Result<BTreeSet<(String, String)>> {
    ensure!(
        table.starts_with("Iface\tDestination"),
        "unrecognized IPv4 routing table"
    );
    let mut best = None;
    let mut routes = BTreeSet::new();
    for line in table.lines().skip(1) {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.get(1).copied() != Some("00000000") {
            continue;
        }
        ensure!(fields.len() >= 8, "incomplete IPv4 default route");
        let flags = u32::from_str_radix(fields[3], 16)?;
        if flags & 1 == 0 || fields[7] != "00000000" {
            continue;
        }
        let metric: u32 = fields[6].parse()?;
        if best.is_some_and(|best| metric > best) {
            continue;
        }
        if best != Some(metric) {
            best = Some(metric);
            routes.clear();
        }
        routes.insert((fields[0].into(), fields[2].into()));
    }
    Ok(routes)
}

#[cfg(any(test, target_os = "macos"))]
fn mac_routes(table: &str) -> Result<BTreeSet<(String, String)>> {
    let mut lines = table.lines();
    let columns = lines
        .find(|line| line.starts_with("Destination"))
        .context("unrecognized IPv4 routing table")?;
    let index = |name| {
        columns
            .split_whitespace()
            .position(|field| field == name)
            .context("missing IPv4 routing table column")
    };
    let (gateway, flags, iface) = (index("Gateway")?, index("Flags")?, index("Netif")?);
    let mut routes = BTreeSet::new();
    for line in lines {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.first().copied() != Some("default") {
            continue;
        }
        ensure!(
            fields.len() > gateway.max(flags).max(iface),
            "incomplete IPv4 default route"
        );
        // An interface-scoped route is not the system-wide default.
        if fields[flags].contains('U') && !fields[flags].contains('I') {
            routes.insert((fields[iface].into(), fields[gateway].into()));
        }
    }
    Ok(routes)
}

pub async fn snapshot(address: Ipv4Addr) -> Result<Option<Snapshot>> {
    tokio::time::timeout(SNAPSHOT_TIMEOUT, async {
        let Some(interface) = bound_interface(address)? else {
            return Ok(None);
        };
        #[cfg(target_os = "linux")]
        let default_routes = linux_routes(&tokio::fs::read_to_string("/proc/net/route").await?)?;
        #[cfg(target_os = "macos")]
        let default_routes = {
            let reply = tokio::process::Command::new("/usr/sbin/netstat")
                .args(["-rn", "-f", "inet"])
                .env("LC_ALL", "C")
                .kill_on_drop(true)
                .output()
                .await?;
            ensure!(reply.status.success(), "could not read IPv4 routing table");
            mac_routes(std::str::from_utf8(&reply.stdout)?)?
        };
        Ok(Some(Snapshot {
            interface,
            default_routes,
        }))
    })
    .await?
}

pub(super) async fn monitor<E, S>(
    initial: Snapshot,
    mut event: impl FnMut() -> E,
    mut snapshot: impl FnMut() -> S,
    mut stop: tokio::sync::watch::Receiver<()>,
) -> Option<OffReason>
where
    E: std::future::Future<Output = Result<Event>>,
    S: std::future::Future<Output = Result<Option<Snapshot>>>,
{
    let mut checks = tokio::time::interval(CHECK_INTERVAL);
    checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let already_stopping = stop.has_changed().unwrap_or(true);
        let (recheck, stopping) = tokio::select! {
            biased;
            event = event() => match event {
                Ok(Event::Recheck) => (true, already_stopping),
                Ok(Event::Disconnected) => return Some(OffReason::NetworkChanged),
                Err(_) => return Some(OffReason::NetworkUnknown),
            },
            _ = stop.changed() => (false, true),
            _ = checks.tick() => (false, false),
        };
        if recheck {
            // Drain bursts without extending the deadline or overlooking a broken event source.
            let deadline = tokio::time::sleep(DEBOUNCE);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut deadline => break,
                    event = event() => match event {
                        Ok(Event::Recheck) => (),
                        Ok(Event::Disconnected) => return Some(OffReason::NetworkChanged),
                        Err(_) => return Some(OffReason::NetworkUnknown),
                    },
                }
            }
            checks.reset();
        }
        match snapshot().await {
            Ok(Some(current)) if current == initial => (),
            Ok(_) => return Some(OffReason::NetworkChanged),
            Err(_) => return Some(OffReason::NetworkUnknown),
        }
        if stopping {
            // An event queued during the final snapshot is newer than the check.
            return match event().now_or_never() {
                Some(Ok(_)) => Some(OffReason::NetworkChanged),
                Some(Err(_)) => Some(OffReason::NetworkUnknown),
                None => None,
            };
        }
    }
}

#[cfg(test)]
pub(super) fn test_snapshot(index: u32) -> Snapshot {
    Snapshot {
        interface: Interface {
            name: "fixture".into(),
            index,
            flags: 0,
            netmask: None,
        },
        default_routes: BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_requires_one_default_route_on_the_bound_interface() {
        let gateway = Ipv4Addr::new(192, 168, 42, 1);
        #[cfg(target_os = "macos")]
        let encoded = gateway.to_string();
        #[cfg(target_os = "linux")]
        let encoded = format!("{:08X}", u32::from_ne_bytes(gateway.octets()));
        let mut snapshot = test_snapshot(7);
        assert_eq!(snapshot.gateway(), None);
        snapshot
            .default_routes
            .insert(("other".into(), encoded.clone()));
        assert_eq!(snapshot.gateway(), None);
        snapshot
            .default_routes
            .insert(("fixture".into(), encoded.clone()));
        assert_eq!(snapshot.gateway(), None);
        snapshot.default_routes.remove(&("other".into(), encoded));
        assert_eq!(snapshot.gateway(), Some(gateway));
    }

    #[test]
    fn compare_active_default_route_identity_not_metadata() {
        let linux = |rows: &str| linux_routes(&format!("Iface\tDestination\n{rows}")).unwrap();
        let before = linux("eth0 00000000 0100000A 0003 1 2 0 00000000");
        assert_eq!(before, linux("eth0 00000000 0100000A 0003 0 0 1 00000000\neth1 00000000 0200000A 0003 0 0 5 00000000"));
        assert_ne!(before, linux("eth0 00000000 0200000A 0003 0 0 0 00000000"));
        let mac = |rows: &str| {
            mac_routes(&format!("Destination Gateway Flags Netif Expire\n{rows}")).unwrap()
        };
        let before = mac("default 10.0.0.1 UGScg en0 777");
        assert_eq!(
            before,
            mac("default 10.0.0.1 UGScg en0 776\ndefault 10.0.0.2 UGScIg awdl0 10")
        );
        assert_ne!(before, mac("default 10.0.0.1 UGScg en1 777"));
    }
}
