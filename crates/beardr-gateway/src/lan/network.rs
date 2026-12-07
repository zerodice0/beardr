mod events;
pub use events::Events;

use std::{collections::BTreeSet, net::Ipv4Addr};

use anyhow::{ensure, Result};
use nix::{
    ifaddrs::getifaddrs,
    net::if_::{if_nametoindex, InterfaceFlags},
};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Interface {
    name: String,
    index: u32,
    flags: i64,
    ip: Ipv4Addr,
    netmask: Option<Ipv4Addr>,
}

#[derive(PartialEq, Eq)]
pub struct Interfaces(BTreeSet<Interface>);

impl Interfaces {
    pub fn private_addresses(&self) -> Vec<Ipv4Addr> {
        self.0
            .iter()
            .filter_map(|entry| {
                (entry.flags & i64::from(InterfaceFlags::IFF_UP.bits()) != 0
                    && entry.ip.is_private())
                .then_some(entry.ip)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

pub fn interfaces() -> Result<Interfaces> {
    let mut result = BTreeSet::new();
    for entry in getifaddrs()? {
        let Some(address) = entry
            .address
            .and_then(|address| address.as_sockaddr_in().map(|addr| addr.ip()))
        else {
            continue;
        };
        let netmask = entry
            .netmask
            .and_then(|mask| mask.as_sockaddr_in().map(|addr| addr.ip()));
        let flags = entry.flags
            & (InterfaceFlags::IFF_UP
                | InterfaceFlags::IFF_RUNNING
                | InterfaceFlags::IFF_LOOPBACK
                | InterfaceFlags::IFF_POINTOPOINT);
        let index = if_nametoindex(entry.interface_name.as_str())?;
        result.insert(Interface {
            name: entry.interface_name,
            index,
            flags: i64::from(flags.bits()),
            ip: address,
            netmask,
        });
    }
    Ok(Interfaces(result))
}

#[derive(PartialEq, Eq)]
pub struct Snapshot {
    interfaces: Interfaces,
    default_routes: BTreeSet<String>,
}

impl Snapshot {
    pub fn private_addresses(&self) -> Vec<Ipv4Addr> {
        self.interfaces.private_addresses()
    }
}

fn parse_routes(table: &str, destination: &str, columns: &[usize]) -> Result<BTreeSet<String>> {
    let mut defaults = BTreeSet::new();
    for line in table.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.get(columns[0]).copied() == Some(destination) {
            ensure!(
                fields.len() > *columns.iter().max().unwrap(),
                "incomplete IPv4 default route"
            );
            defaults.insert(
                columns
                    .iter()
                    .map(|&index| fields[index])
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
    }
    Ok(defaults)
}

pub async fn snapshot() -> Result<Snapshot> {
    #[cfg(target_os = "linux")]
    let default_routes = {
        let table = tokio::fs::read_to_string("/proc/net/route").await?;
        ensure!(
            table.starts_with("Iface\tDestination"),
            "unrecognized IPv4 routing table"
        );
        // Destination, interface, gateway, flags, metric and mask. Exclude usage counters.
        parse_routes(&table, "00000000", &[1, 0, 2, 3, 6, 7])?
    };
    #[cfg(target_os = "macos")]
    let default_routes = {
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            tokio::process::Command::new("/usr/sbin/netstat")
                .args(["-rn", "-f", "inet"])
                .env("LC_ALL", "C")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        let table = std::str::from_utf8(&reply.stdout)?;
        ensure!(
            reply.status.success() && table.lines().any(|line| line.starts_with("Destination")),
            "could not read IPv4 routing table"
        );
        // Destination, gateway, flags and interface; ignore expiry counters.
        parse_routes(table, "default", &[0, 1, 2, 3])?
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let default_routes =
        anyhow::bail!("LAN network monitoring is supported on Linux and macOS only");
    Ok(Snapshot {
        interfaces: interfaces()?,
        default_routes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_routes_include_gateway_and_interface_but_not_counters() {
        let linux = |value| parse_routes(value, "00000000", &[1, 0, 2, 3, 6, 7]).unwrap();
        let mac = |value| parse_routes(value, "default", &[0, 1, 2, 3]).unwrap();
        let before = "eth0 00000000 0100000A 0003 1 2 0 00000000";
        assert_eq!(
            linux(before),
            linux("eth0 00000000 0100000A 0003 0 0 0 00000000")
        );
        assert_ne!(
            linux(before),
            linux("eth0 00000000 0200000A 0003 0 0 0 00000000")
        );
        let before = "default 10.0.0.1 UGScg en0 777";
        assert_eq!(mac(before), mac("default 10.0.0.1 UGScg en0 776"));
        assert_ne!(mac(before), mac("default 10.0.0.1 UGScg en1 777"));
    }
}
