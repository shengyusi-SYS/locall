//! User-supplied candidates are private to this node. Keep the original
//! hostname for every dial, never persist a resolved IP or a carrier handle.
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use sqlx::types::Json;
use url::Host;

use super::{Node, is_unicast, pairing};
use crate::{CoreError, DEFAULT_DIRECT_PORT, Device, Result};

pub(super) async fn add_fixed_address(
    sql: &mut sqlx::SqliteConnection,
    pairing: &str,
    address: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE devices SET fixed_addresses=json_insert(fixed_addresses,'$[#]',?)
         WHERE pairing_id=? AND mutual=1
         AND NOT EXISTS (SELECT 1 FROM json_each(fixed_addresses) WHERE value=?)",
    )
    .bind(address)
    .bind(pairing)
    .bind(address)
    .execute(sql)
    .await?;
    Ok(())
}

pub(crate) struct FixedAddress {
    pub address: String,
    pub host: String,
    pub port: u16,
}

impl FixedAddress {
    pub fn parse(value: &str) -> Result<Self> {
        let invalid =
            || CoreError::invalid("Enter an IP address or domain, optionally followed by a port");
        let value = value.trim();
        // An unbracketed IPv6 address never has a port suffix.
        let (host, port) = if let Ok(ip) = value.parse::<Ipv6Addr>() {
            (Host::Ipv6(ip), DEFAULT_DIRECT_PORT)
        } else {
            let (name, port) = match value.rsplit_once(':') {
                Some((name, port)) if !value.ends_with(']') => {
                    let port = port
                        .parse::<std::num::NonZeroU16>()
                        .map_err(|_| invalid())?;
                    (name, port.get())
                }
                _ => (value, DEFAULT_DIRECT_PORT),
            };
            (Host::parse(name).map_err(|_| invalid())?, port)
        };
        let address = if port == DEFAULT_DIRECT_PORT {
            host.to_string()
        } else {
            format!("{host}:{port}")
        };
        let host = match host {
            Host::Domain(name) => name,
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => ip.to_string(),
        };
        if let Ok(ip) = host.parse::<IpAddr>()
            && !matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local())
            && !is_unicast(SocketAddr::new(ip, port))
        {
            return Err(invalid());
        }
        Ok(Self {
            address,
            host,
            port,
        })
    }
}

impl Node {
    pub async fn set_device_addresses(
        &self,
        peer_id: &str,
        addresses: Vec<String>,
    ) -> Result<Device> {
        let mut saved = Vec::new();
        for address in addresses {
            let value = FixedAddress::parse(&address)?.address;
            if !saved.contains(&value) {
                saved.push(value);
            }
        }
        let peer = peer_id.to_owned();
        let device = self.execute(move |state| Box::pin(async move {
            let row = sqlx::query("UPDATE devices SET fixed_addresses=? WHERE peer_id=? AND mutual=1 RETURNING *")
                .bind(Json(saved))
                .bind(peer)
                .fetch_optional(&state.pool)
                .await?
                .ok_or_else(|| CoreError::new("NOT_FOUND", "Device not found"))?;
            pairing::device(&row)
        })).await?;
        if let Ok(runtime) = self.transport().await {
            runtime.addresses_changed(peer_id).await;
        }
        Ok(device)
    }

    pub(crate) async fn remember_pairing_address(&self, id: &str, address: String) -> Result<()> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let mut sql = state.pool.acquire().await?;
                // Keep the address local to this verification session until
                // both commits. Existing pairs have already cleared the route.
                let updated = sqlx::query(
                    "UPDATE pairings SET route=json_set(route,'$.fixed',?)
                     WHERE id=? AND route IS NOT NULL AND cancelled=0",
                )
                .bind(&address)
                .bind(&id)
                .execute(&mut *sql)
                .await?;
                if updated.rows_affected() == 0 {
                    add_fixed_address(&mut sql, &id, &address).await?;
                }
                Ok(())
            })
        })
        .await
    }

    pub(crate) async fn dial_addresses(&self, id: iroh::EndpointId) -> Result<Vec<FixedAddress>> {
        let peer = id.to_string();
        self.execute(move |state| {
            Box::pin(async move {
                let addresses = sqlx::query_scalar::<_, Json<Vec<String>>>(
                    "SELECT fixed_addresses FROM devices WHERE peer_id=? AND mutual=1",
                )
                .bind(peer)
                .fetch_optional(&state.pool)
                .await?;
                addresses
                    .into_iter()
                    .flat_map(|list| list.0)
                    .map(|s| FixedAddress::parse(&s))
                    .collect()
            })
        })
        .await
    }
}

#[test]
fn direct_address_normalizes_the_default_port_and_ipv6() {
    for (input, saved, port) in [
        (
            " NAS.example.org:13132 ",
            "nas.example.org",
            DEFAULT_DIRECT_PORT,
        ),
        ("192.0.2.1", "192.0.2.1", DEFAULT_DIRECT_PORT),
        ("2001:db8::1", "[2001:db8::1]", DEFAULT_DIRECT_PORT),
        ("[2001:db8::1]:4600", "[2001:db8::1]:4600", 4600),
    ] {
        let address = FixedAddress::parse(input).unwrap();
        assert_eq!(address.address, saved);
        assert_eq!(FixedAddress::parse(saved).unwrap().port, port);
    }
    for invalid in ["", "nas:0", "nas:65536", "https://nas", "nas/path"] {
        assert!(FixedAddress::parse(invalid).is_err(), "{invalid}");
    }
}
