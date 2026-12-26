//! Each invitation owns its temporary hints. A paired device remembers only
//! its latest authenticated UDP path per family and authenticated relay URLs.

use std::net::SocketAddr;

use iroh::{EndpointAddr, EndpointId, TransportAddr};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqliteConnection, types::Json};

use super::Node;
use crate::{Result, model::now_ms};

#[derive(Serialize, Deserialize)]
pub(crate) struct PairingRoute {
    pub address: EndpointAddr,
    pub direct: Option<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
    #[serde(skip)]
    pub peer_name: String,
}

impl PairingRoute {
    pub(super) async fn remember(mut self, sql: &mut SqliteConnection) -> Result<()> {
        self.address
            .addrs
            .retain(|a| matches!(a, TransportAddr::Relay(_)));
        record(sql, self.address, self.direct).await
    }
}

async fn record(
    sql: &mut SqliteConnection,
    address: EndpointAddr,
    direct: Option<SocketAddr>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO peer_addresses(peer_id,relays,ipv4,ipv6)
         SELECT ?1,?2,?3,?4 WHERE EXISTS(SELECT 1 FROM devices WHERE peer_id=?1 AND mutual=1)
         ON CONFLICT(peer_id) DO UPDATE SET
           relays=CASE WHEN ?5 THEN excluded.relays ELSE peer_addresses.relays END,
           ipv4=coalesce(excluded.ipv4,peer_addresses.ipv4),
           ipv6=coalesce(excluded.ipv6,peer_addresses.ipv6)
         WHERE ?5 OR (excluded.ipv4 IS NOT NULL AND excluded.ipv4 IS NOT peer_addresses.ipv4)
                  OR (excluded.ipv6 IS NOT NULL AND excluded.ipv6 IS NOT peer_addresses.ipv6)",
    )
    .bind(address.id.to_string())
    .bind(Json(&address))
    .bind(direct.filter(SocketAddr::is_ipv4).map(|ip| ip.to_string()))
    .bind(direct.filter(SocketAddr::is_ipv6).map(|ip| ip.to_string()))
    .bind(!address.addrs.is_empty())
    .execute(sql)
    .await?;
    Ok(())
}

impl Node {
    pub(crate) async fn remember_direct(&self, id: EndpointId, direct: SocketAddr) -> Result<()> {
        self.execute(move |state| {
            Box::pin(async move {
                let mut sql = state.pool.acquire().await?;
                record(&mut sql, EndpointAddr::new(id), Some(direct)).await
            })
        })
        .await
    }

    pub(crate) async fn peer_history(&self, id: EndpointId) -> Result<EndpointAddr> {
        self.execute(move |state| {
            Box::pin(async move {
                let mut address = EndpointAddr::new(id);
                if let Some(row) =
                    sqlx::query("SELECT relays,ipv4,ipv6 FROM peer_addresses WHERE peer_id=?")
                        .bind(id.to_string())
                        .fetch_optional(&state.pool)
                        .await?
                {
                    let Json(relays): Json<EndpointAddr> = row.try_get("relays")?;
                    address
                        .addrs
                        .extend(relays.relay_urls().cloned().map(TransportAddr::Relay));
                    for family in ["ipv4", "ipv6"] {
                        if let Some(ip) = row
                            .try_get::<Option<String>, _>(family)?
                            .and_then(|s| s.parse().ok())
                        {
                            address.addrs.insert(TransportAddr::Ip(ip));
                        }
                    }
                }
                Ok(address)
            })
        })
        .await
    }

    pub(crate) async fn pairing_route(&self, id: &str) -> Result<Option<PairingRoute>> {
        let id = id.to_owned();
        self.execute(move |state| Box::pin(async move {
            let route: Option<Json<PairingRoute>> = sqlx::query_scalar(
                "SELECT route FROM pairings WHERE id=? AND route IS NOT NULL AND cancelled=0
                 AND (local_committed OR expires_at>?) AND NOT (local_committed AND remote_committed)",
            ).bind(id).bind(now_ms()).fetch_optional(&state.pool).await?;
            Ok(route.map(|route| route.0))
        })).await
    }
}
