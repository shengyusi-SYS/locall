//! Read the host's existing neighbor discovery records only on a detail request.
//! A route table alone cannot identify who advertised an on-link prefix.
use std::{net::Ipv6Addr, time::Duration};

use moka::future::Cache;
use netdev::ipnet::Ipv6Net;
use tokio::time::timeout;

use super::prefix::{Advertised, global};
use crate::network::Interface;

#[derive(Debug)]
pub(in crate::network) struct Advertisements(Cache<(u32, String), Advertised>);

impl Default for Advertisements {
    fn default() -> Self {
        // Service and device views poll independently. Coalesce their reads
        // without caching the actual next hop, which can change at any time.
        Self(
            Cache::builder()
                .time_to_live(Duration::from_secs(15))
                .build(),
        )
    }
}

impl Advertisements {
    pub(in crate::network) fn clear(&self) {
        self.0.invalidate_all();
    }

    pub(super) async fn read(&self, nic: &Interface) -> Advertised {
        self.0
            .get_with((nic.index, nic.device.clone()), async {
                timeout(Duration::from_millis(750), read_link(nic))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            })
            .await
    }
}

#[cfg(target_os = "macos")]
async fn read_link(nic: &Interface) -> Option<Advertised> {
    // Numeric output avoids reverse DNS. ndp handles Darwin's variable-length
    // prefix records and the per-interface zone identifiers.
    async fn list(option: &str) -> Option<String> {
        let result = tokio::process::Command::new("/usr/sbin/ndp")
            .arg(option)
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        result
            .status
            .success()
            .then(|| String::from_utf8_lossy(&result.stdout).into_owned())
    }
    let (routers, prefixes) = tokio::join!(list("-rn"), list("-pn"));
    Some(ndp(
        &nic.device,
        &routers.unwrap_or_default(),
        &prefixes.unwrap_or_default(),
    ))
}

#[cfg(any(target_os = "macos", test))]
fn ndp(device: &str, routers: &str, prefixes: &str) -> Advertised {
    let router = |word: &str| {
        let (addr, zone) = word.split_once('%').unwrap_or((word, device));
        let ip = addr.parse::<Ipv6Addr>().ok()?;
        (zone == device && ip.is_unicast_link_local()).then_some(ip)
    };
    let mut result = Advertised::new();
    for line in routers.lines() {
        if let Some((addr, rest)) = line.split_once(" if=")
            && let Some((link, flags)) = rest.split_once(", flags=")
            && link == device
            && !flags.split(',').next().is_some_and(|f| f.contains('S'))
            && !line.contains("expire=0s")
            && let Some(ip) = router(addr)
        {
            result.entry(ip).or_default();
        }
    }
    let mut current = None;
    for line in prefixes.lines() {
        if let Some((prefix, link)) = line.split_once(" if=") {
            current = prefix.parse::<Ipv6Net>().ok().filter(|net| {
                link == device && global(net.addr()) && (3..128).contains(&net.prefix_len())
            });
        } else if line.contains("expired") {
            current = None;
        } else if let Some(net) = current
            && let Some(ip) = line.split_whitespace().next().and_then(router)
        {
            result.entry(ip).or_default().insert(net.trunc());
        }
    }
    result
}

#[cfg(target_os = "linux")]
async fn read_link(nic: &Interface) -> Option<Advertised> {
    use zbus::{Connection, Proxy, proxy::MethodFlags};
    let bus = Connection::system().await.ok()?;
    let manager = Proxy::new(
        &bus,
        "org.freedesktop.network1",
        "/org/freedesktop/network1",
        "org.freedesktop.network1.Manager",
    )
    .await
    .ok()?;
    // Ask an already running networkd. Never activate it on another manager's host.
    let data: String = manager
        .call_with_flags(
            "DescribeLink",
            MethodFlags::NoAutoStart.into(),
            &(nic.index as i32,),
        )
        .await
        .ok()??;
    networkd(&data, nic.index)
}

#[cfg(any(target_os = "linux", test))]
fn networkd(data: &str, index: u32) -> Option<Advertised> {
    use serde::Deserialize;
    use serde_json::Value;
    fn address(field: &Value) -> Option<Ipv6Addr> {
        <[u8; 16]>::deserialize(field).ok().map(Ipv6Addr::from)
    }
    let link: Value = serde_json::from_str(data).ok()?;
    if link["Index"] != index {
        return None;
    }
    let mut routers = Advertised::new();
    for (section, addr, length) in [
        ("Addresses", "Address", "PrefixLength"),
        ("Routes", "Destination", "DestinationPrefixLength"),
    ] {
        for item in link[section].as_array().into_iter().flatten() {
            if item["ConfigSource"] != "NDisc" {
                continue;
            }
            let Some(router) =
                address(&item["ConfigProvider"]).filter(Ipv6Addr::is_unicast_link_local)
            else {
                continue;
            };
            let prefixes = routers.entry(router).or_default();
            // A route via this router can point anywhere. Only an address
            // or an on-link prefix identifies the local network it supplied.
            if item["Gateway"].is_null()
                && let Some(ip) = address(&item[addr]).filter(|ip| global(*ip))
                && let Some(bits @ 3..128) = item[length].as_u64()
                && let Ok(net) = Ipv6Net::new(ip, bits as u8)
            {
                prefixes.insert(net.trunc());
            }
        }
    }
    Some(routers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn darwin_router_and_prefix_lists_are_scoped_to_the_egress() {
        let seen = ndp(
            "en0",
            "fe80::1%en0 if=en0, flags=O, pref=medium, expire=28m47s\n\
             fe80::2%en0 if=en0, flags=MOT, pref=medium, expire=28m32s\n\
             fe80::3%en1 if=en1, flags=O, pref=medium, expire=29m",
            "2001:db8:100::/64 if=en0
flags=ALO vltime=5958, pltime=2358, expire=1h37m50s, ref=3
  advertised by
    fe80::2%en0 (reachable)
2001:db8:200::/64 if=en1
  advertised by
    fe80::1%en1 (reachable)
fe80::%en0/64 if=en0
  No advertising router",
        );
        assert_eq!(seen.len(), 2);
        assert!(seen[&"fe80::1".parse().unwrap()].is_empty());
        assert_eq!(
            seen[&"fe80::2".parse().unwrap()],
            ["2001:db8:100::/64".parse().unwrap()].into()
        );
    }

    #[test]
    fn networkd_uses_the_address_provider_instead_of_the_default_route() {
        let data = serde_json::json!({
            "Index": 4,
            "Addresses": [{
                "Address": "2001:db8::4".parse::<Ipv6Addr>().unwrap().octets(),
                "PrefixLength": 64, "ConfigSource": "NDisc",
                "ConfigProvider": "fe80::a".parse::<Ipv6Addr>().unwrap().octets()
            }],
            "Routes": [{
                "Gateway": "fe80::b".parse::<Ipv6Addr>().unwrap().octets(),
                "DestinationPrefixLength": 0, "ConfigSource": "NDisc",
                "ConfigProvider": "fe80::b".parse::<Ipv6Addr>().unwrap().octets()
            }]
        });
        let seen = networkd(&data.to_string(), 4).unwrap();
        assert!(seen[&"fe80::b".parse().unwrap()].is_empty());
        assert_eq!(
            seen[&"fe80::a".parse().unwrap()],
            ["2001:db8::/64".parse().unwrap()].into()
        );
    }
}
