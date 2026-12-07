use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

use anyhow::{ensure, Context, Result};
use nix::{libc, unistd::geteuid};
use serde::{Deserialize, Serialize};

use super::{network, private_address};

const FILE: &str = "lan-restart.json";
const LIMIT: usize = 4096;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub address: SocketAddrV4,
    pub network: Identity,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub interface: String,
    pub netmask: Option<Ipv4Addr>,
    pub gateway: Option<Ipv4Addr>,
    pub mac: Option<network::Mac>,
}

impl Identity {
    pub fn compare(&self, current: &Self) -> Result<(), Blocked> {
        if self.interface != current.interface {
            return Err(Blocked::Interface);
        }
        compare_field(
            self.netmask,
            current.netmask,
            Blocked::Netmask,
            Blocked::NetmaskUnknown,
        )?;
        compare_field(
            self.gateway,
            current.gateway,
            Blocked::Gateway,
            Blocked::GatewayUnknown,
        )?;
        compare_field(
            self.mac,
            current.mac,
            Blocked::GatewayMac,
            Blocked::GatewayMacUnknown,
        )
    }
}

fn compare_field<T: Eq>(
    saved: Option<T>,
    current: Option<T>,
    changed: Blocked,
    unknown: Blocked,
) -> Result<(), Blocked> {
    match (saved, current) {
        (Some(saved), Some(current)) if saved == current => Ok(()),
        (Some(_), Some(_)) => Err(changed),
        _ => Err(unknown),
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocked {
    Address,
    Interface,
    Netmask,
    Gateway,
    GatewayMac,
    NetmaskUnknown,
    GatewayUnknown,
    GatewayMacUnknown,
    NetworkUnknown,
    State,
    PortInUse,
    Listener,
}

impl Blocked {
    pub fn description(self) -> &'static str {
        match self {
            Self::Address => "not the same network (saved private IPv4 address is not active)",
            Self::Interface => "not the same network (interface changed)",
            Self::Netmask => "not the same network (IPv4 netmask changed)",
            Self::Gateway => "not the same network (IPv4 default gateway changed)",
            Self::GatewayMac => "not the same network (default gateway MAC changed)",
            Self::NetmaskUnknown => "could not verify the IPv4 netmask",
            Self::GatewayUnknown => {
                "could not verify a unique IPv4 default gateway on the LAN interface"
            }
            Self::GatewayMacUnknown => "could not verify the default gateway MAC",
            Self::NetworkUnknown => "could not verify the current network",
            Self::State => "could not read saved LAN consent; run lan disable to clear it",
            Self::PortInUse => "saved LAN port is already in use",
            Self::Listener => "could not start the saved LAN listener",
        }
    }
}

pub(super) fn load(dir: &Path) -> Result<Option<Saved>> {
    load_for_owner(dir, geteuid().as_raw())
}

fn load_for_owner(dir: &Path, owner: u32) -> Result<Option<Saved>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(FILE))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("open saved LAN consent"),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.mode() & 0o7777 == 0o600
            && metadata.uid() == owner
            && metadata.len() <= LIMIT as u64,
        "saved LAN consent must be a user-owned regular file with mode 0600"
    );
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "saved LAN consent is too large");
    let saved: Saved = serde_json::from_slice(&bytes).context("invalid saved LAN consent")?;
    private_address(&saved.address.ip().to_string(), saved.address.port())?;
    ensure!(
        !saved.network.interface.is_empty()
            && saved.network.mac.as_ref().is_none_or(network::valid_mac),
        "invalid saved LAN network identity"
    );
    Ok(Some(saved))
}

pub(super) fn save(dir: &Path, saved: &Saved) -> Result<()> {
    let mut temporary = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(dir)?;
    temporary.write_all(&serde_json::to_vec(saved)?)?;
    temporary.as_file().sync_all()?;
    temporary.persist(dir.join(FILE))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn clear(dir: &Path) -> Result<()> {
    match fs::remove_file(dir.join(FILE)) {
        Ok(()) => File::open(dir)?
            .sync_all()
            .context("sync LAN consent removal"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("remove saved LAN consent"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_rejects_another_owner_even_with_secure_permissions() {
        let dir = tempfile::tempdir().unwrap();
        save(
            dir.path(),
            &Saved {
                address: SocketAddrV4::new(Ipv4Addr::new(192, 168, 42, 2), 8443),
                network: Identity {
                    interface: "fixture".into(),
                    netmask: None,
                    gateway: None,
                    mac: None,
                },
            },
        )
        .unwrap();
        assert!(load(dir.path()).unwrap().is_some());
        assert!(load_for_owner(dir.path(), geteuid().as_raw().wrapping_add(1)).is_err());
    }
}
