use std::{net::SocketAddr, path::Path, time::Duration};

use locall_core::{
    AddressProbes, Congestion, ConnectionPath, CreateService, CreateShareLink, EndpointInput,
    EntryPort, EntryStatus, LinkMode, MeasurementMode, MeasurementRequest, MeasurementTarget,
    NetworkSetting, Node, NodeConfig, PairingState, SendProfile, Service, ServiceConnectionState,
    ServiceDirection, ServiceMeasurement, ServiceRule, ShareDuration, UpdateService,
    UpdateServiceTuning, UpdateSettings, UpdateTcp, UpdateTransport, UseService,
    node::decode_invitation,
};
use tokio_util::sync::CancellationToken;

fn assert_measured_path(
    measurement: ServiceMeasurement,
    path: ConnectionPath,
    senders: [SendProfile; 2],
) {
    assert!(measurement.latency_ms > 0.0);
    assert_eq!(measurement.mode, MeasurementMode::Quick);
    for (direction, sender) in [measurement.upload, measurement.download]
        .into_iter()
        .zip(senders)
    {
        assert_eq!(direction.sender, sender);
        assert_eq!(direction.path, path);
        assert!(direction.bytes > 0 && direction.bytes <= 16 * 1024 * 1024);
        assert!(direction.bits_per_second > 0);
    }
}
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};

fn port_rule(target: impl Into<String>, web_url: Option<String>) -> ServiceRule {
    ServiceRule::Port {
        endpoint: EndpointInput {
            protocol: locall_core::Protocol::Tcp,
            id: None,
            name: None,
            target: target.into(),
            web_url,
        },
    }
}

async fn share(provider: &Node, service: &Service, peer: &str) {
    let device = provider
        .devices()
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.peer_id == peer)
        .unwrap();
    let selected = locall_core::GrantRequest {
        pairing_id: device.pairing_id,
        target_generation: service.target_generation,
    };
    provider
        .set_grant(&service.id, peer, Some(selected))
        .await
        .unwrap();
}

fn single_target(provider: &Node, service: &Service, port: Option<u16>) -> UseService {
    let endpoint = &service.endpoints[0];
    UseService {
        peer_id: provider.device_id(),
        service_id: service.id.clone(),
        endpoint_id: Some(endpoint.id.clone()),
        ports: port
            .into_iter()
            .map(|port| EntryPort {
                endpoint_id: endpoint.id.clone(),
                port,
            })
            .collect(),
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn node(directory: &Path, name: &str) -> Node {
    private_node(directory, name, UpdateSettings::default()).await
}

async fn private_node(directory: &Path, name: &str, settings: UpdateSettings) -> Node {
    let mut config = NodeConfig::new(directory);
    config.name = name.to_owned();
    let node = Node::open(config).await.unwrap();
    node.update_settings(UpdateSettings {
        infrastructure_mode: Some("private".into()),
        ..settings
    })
    .await
    .unwrap();
    node.start_runtime().await.unwrap();
    node
}

#[tokio::test]
async fn pending_network_tracks_the_running_listener_until_applied_or_reverted() {
    let directory = tempfile::tempdir().unwrap();
    let tcp = |port| UpdateSettings {
        tcp: Some(UpdateTcp {
            bind: Some(Some(([127, 0, 0, 1], port).into())),
            ..Default::default()
        }),
        ..Default::default()
    };
    let node = private_node(directory.path(), "设备", tcp(0)).await;
    node.update_settings(tcp(42001)).await.unwrap();
    let view = node.snapshot().await.unwrap();
    assert_eq!(view.network.network_pending, [NetworkSetting::Tcp]);
    node.update_settings(tcp(0)).await.unwrap();
    node.update_settings(UpdateSettings {
        address_probes: Some(AddressProbes::Custom {
            urls: vec!["stun://127.0.0.1:3478".into()],
        }),
        proxy_url: Some("http://127.0.0.1:8080".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        node.snapshot().await.unwrap().network.network_pending,
        [NetworkSetting::Infrastructure]
    );
    node.update_settings(UpdateSettings {
        address_probes: Some(AddressProbes::Auto),
        proxy_url: Some(String::new()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(
        node.snapshot()
            .await
            .unwrap()
            .network
            .network_pending
            .is_empty()
    );
    node.stop_runtime().await.unwrap();
}

async fn echo_target() -> (SocketAddr, JoinHandle<()>) {
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = target.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = target.accept().await {
            tokio::spawn(async move {
                let (mut reader, mut writer) = stream.into_split();
                let _ = tokio::io::copy(&mut reader, &mut writer).await;
            });
        }
    });
    (address, task)
}

async fn confirm_codes(provider: &Node, consumer: &Node, pairing_id: &str) {
    let provider_session = provider.pairing(pairing_id).await.unwrap();
    let consumer_session = consumer.pairing(pairing_id).await.unwrap();
    assert_eq!(provider_session.code, consumer_session.code);
    assert_eq!(provider_session.state, PairingState::WaitingConfirmation);
    assert_eq!(consumer_session.state, PairingState::WaitingConfirmation);
    provider.confirm_pairing(pairing_id).await.unwrap();
    consumer.confirm_pairing(pairing_id).await.unwrap();
}

async fn confirm_both(provider: &Node, consumer: &Node, pairing_id: &str) {
    confirm_codes(provider, consumer, pairing_id).await;
    let provider_name = provider.settings().await.unwrap().node_name;
    let consumer_name = consumer.settings().await.unwrap().node_name;
    let synchronized = timeout(Duration::from_secs(12), async {
        loop {
            if provider.pairing(pairing_id).await.unwrap().state == PairingState::Completed
                && consumer.pairing(pairing_id).await.unwrap().state == PairingState::Completed
                && provider
                    .devices()
                    .await
                    .unwrap()
                    .first()
                    .is_some_and(|device| device.name == consumer_name)
                && consumer
                    .devices()
                    .await
                    .unwrap()
                    .first()
                    .is_some_and(|device| device.name == provider_name)
            {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        synchronized.is_ok(),
        "provider={:?}, consumer={:?}",
        provider.pairing(pairing_id).await.unwrap().state,
        consumer.pairing(pairing_id).await.unwrap().state
    );
    assert_eq!(provider.devices().await.unwrap()[0].name, consumer_name);
    assert_eq!(consumer.devices().await.unwrap()[0].name, provider_name);
}

#[tokio::test]
#[ignore = "requires iroh public discovery and relay"]
async fn cold_start_invitation_pairs_by_node_id() {
    let directories = tempfile::tempdir().unwrap();
    let provider = Node::open(NodeConfig::new(directories.path().join("provider")))
        .await
        .unwrap();
    let consumer = Node::open(NodeConfig::new(directories.path().join("consumer")))
        .await
        .unwrap();
    let (invitation, started) = tokio::join!(
        async {
            provider.start_runtime().await.unwrap();
            provider.create_invitation().await.unwrap()
        },
        consumer.start_runtime()
    );
    started.unwrap();
    let payload = decode_invitation(&invitation.text).unwrap();
    assert_eq!(payload.endpoint.id.to_string(), provider.device_id());
    assert!(payload.endpoint.addrs.is_empty());
    assert!(invitation.text.len() < 140);
    let pairing = consumer.begin_pairing(&invitation.text).await.unwrap();
    confirm_both(&provider, &consumer, &pairing.id).await;
    eprintln!(
        "NodeID invitation length: {} characters",
        invitation.text.len()
    );
    consumer.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
}

#[tokio::test]
async fn share_link_retries_use_one_grant_and_keep_independent_access() {
    let dirs = tempfile::tempdir().unwrap();
    let provider = node(&dirs.path().join("provider"), "Studio").await;
    let consumer = node(&dirs.path().join("consumer"), "Laptop").await;
    let (target, echo) = echo_target().await;
    let origin = format!("http://localhost:{}", target.port());
    let web_url = format!("{origin}/app?view=home#main");
    let service = provider
        .create_service(CreateService {
            name: "Echo".into(),
            rule: port_rule(target.to_string(), Some(web_url.clone())),
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
        })
        .await
        .unwrap();
    let create = || {
        provider.create_share_link(CreateShareLink {
            service_id: service.id.clone(),
            target_generation: service.target_generation,
            max_devices: 1,
            duration: ShareDuration::Day,
            lan: false,
        })
    };
    let first = create().await.unwrap();
    let offer = consumer.preview_share_link(&first.text).await.unwrap();
    assert_eq!(offer.service.id, service.id);
    assert!(!offer.already_authorized);
    assert_eq!(offer.service.endpoints[0].web_url.as_ref(), Some(&origin));
    assert!(consumer.remote_services().await.unwrap().is_empty());
    assert!(provider.devices().await.unwrap().is_empty());
    assert!(
        provider.share_links(None).await.unwrap()[0]
            .claims
            .is_empty()
    );

    // The target already uses the default port on this host.
    let used = consumer
        .claim_share_link(&first.text, vec![])
        .await
        .unwrap();
    let directory = consumer.remote_services().await.unwrap();
    assert_eq!(directory[0].endpoints[0].web_url.as_ref(), Some(&web_url));
    let conflict = &used.conflicts[0];
    let entry = consumer
        .use_shared_service(UseService {
            peer_id: used.peer_id,
            service_id: used.service_id,
            endpoint_id: None,
            ports: vec![EntryPort {
                endpoint_id: conflict.endpoint_id.clone(),
                port: conflict.suggested_port,
            }],
        })
        .await
        .unwrap()
        .entries
        .remove(0);
    let reopened = consumer
        .claim_share_link(&first.text, vec![])
        .await
        .unwrap();
    assert_eq!(reopened.entries[0].id, entry.id);
    assert_eq!(reopened.entries[0].listen_addr, entry.listen_addr);
    assert!(provider.devices().await.unwrap()[0].guest);
    assert_eq!(provider.share_links(None).await.unwrap()[0].claims.len(), 1);
    let mut stream = TcpStream::connect(&entry.listen_addr).await.unwrap();
    stream.write_all(b"link").await.unwrap();
    let mut answer = [0; 4];
    timeout(Duration::from_secs(8), stream.read_exact(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&answer, b"link");

    // Explicit pairing upgrades the relationship; this grant still belongs to the link.
    let invitation = provider.create_invitation().await.unwrap();
    let pairing = consumer.begin_pairing(&invitation.text).await.unwrap();
    confirm_both(&provider, &consumer, &pairing.id).await;
    assert!(!provider.devices().await.unwrap()[0].guest);
    provider.end_share_link(&first.link.id).await.unwrap();
    assert!(
        provider
            .services_for_peer(&consumer.device_id())
            .await
            .unwrap()
            .is_empty()
    );
    timeout(Duration::from_secs(5), async {
        while matches!(stream.read(&mut answer).await, Ok(n) if n>0) {}
    })
    .await
    .unwrap();

    // This used to create a second pairing and fail after both confirmations.
    provider
        .update_service(
            &service.id,
            UpdateService {
                name: Some("Renamed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let second = create().await.unwrap();
    let ports = || {
        vec![EntryPort {
            endpoint_id: service.endpoints[0].id.clone(),
            port: free_port(),
        }]
    };
    let used = consumer
        .claim_share_link(&second.text, ports())
        .await
        .unwrap();
    assert_eq!(used.entries.len(), 1);
    assert_eq!(consumer.devices().await.unwrap()[0].pairing_id, pairing.id);
    let third = create().await.unwrap();
    let offer = consumer.preview_share_link(&third.text).await.unwrap();
    assert!(offer.already_authorized);
    assert_eq!(offer.service.endpoints[0].web_url.as_ref(), Some(&web_url));
    let again = consumer
        .claim_share_link(&third.text, vec![])
        .await
        .unwrap();
    assert_eq!(again.entries[0].id, used.entries[0].id);
    provider.end_share_link(&third.link.id).await.unwrap();
    let grant = provider.grants(&service.id).await.unwrap().remove(0);
    assert!(grant.enabled);
    assert_eq!(grant.share_link_id, Some(second.link.id));

    // The same selection survives a rename, but never issues access to a new target.
    provider
        .update_service(
            &service.id,
            UpdateService {
                rule: Some(port_rule(format!("127.0.0.1:{}", free_port()), None)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(create().await.unwrap_err().code, "GRANT_STALE");
    assert!(
        provider
            .share_links(None)
            .await
            .unwrap()
            .iter()
            .all(|link| link.ended)
    );
    consumer.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
    echo.abort();
}

#[tokio::test]
async fn share_link_counts_each_device_once_even_when_claims_race() {
    let dirs = tempfile::tempdir().unwrap();
    let provider = node(&dirs.path().join("provider"), "Studio").await;
    let first = node(&dirs.path().join("first"), "Phone").await;
    let second = node(&dirs.path().join("second"), "Laptop").await;
    let third = node(&dirs.path().join("third"), "Tablet").await;
    let service = provider
        .create_service(CreateService {
            name: "Docs".into(),
            rule: port_rule(format!("127.0.0.1:{}", free_port()), None),
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
        })
        .await
        .unwrap();
    let link = provider
        .create_share_link(CreateShareLink {
            service_id: service.id,
            target_generation: service.target_generation,
            max_devices: 2,
            duration: ShareDuration::Day,
            lan: false,
        })
        .await
        .unwrap();
    first.claim_share_link(&link.text, vec![]).await.unwrap();
    let (a, b) = tokio::join!(
        second.claim_share_link(&link.text, vec![]),
        third.claim_share_link(&link.text, vec![])
    );
    let (other, denied) = match (a, b) {
        (Ok(_), Err(error)) => (error, &third),
        (Err(error), Ok(_)) => (error, &second),
        _ => panic!("one place should remain"),
    };
    assert_eq!(other.code, "SHARE_FULL");
    provider.close_share_link(&link.link.id).await.unwrap();
    assert_eq!(
        denied
            .preview_share_link(&link.text)
            .await
            .unwrap_err()
            .code,
        "SHARE_CLOSED"
    );
    first.claim_share_link(&link.text, vec![]).await.unwrap();
    provider
        .revoke_share_claim(&link.link.id, &first.device_id())
        .await
        .unwrap();
    let status = provider.share_links(None).await.unwrap().remove(0);
    assert!(status.closed && !status.ended);
    assert_eq!(status.claims.len(), 2);
    assert_eq!(status.claims.iter().filter(|c| c.active).count(), 1);
    assert_eq!(provider.devices().await.unwrap().len(), 1);
    assert_eq!(
        first.preview_share_link(&link.text).await.unwrap_err().code,
        "SHARE_REVOKED"
    );
    provider.end_share_link(&link.link.id).await.unwrap();
    assert_eq!(
        first.preview_share_link(&link.text).await.unwrap_err().code,
        "SHARE_ENDED"
    );
    for node in [first, second, third, provider] {
        node.stop_runtime().await.unwrap();
    }
}

#[tokio::test]
async fn paired_nodes_forward_and_revoke_a_real_tcp_stream() {
    let directories = tempfile::tempdir().unwrap();
    let provider = node(&directories.path().join("provider"), "提供设备").await;
    let consumer = node(&directories.path().join("consumer"), "访问设备").await;

    let invitation = provider.create_invitation().await.unwrap();
    assert!(
        !decode_invitation(&invitation.text)
            .unwrap()
            .endpoint
            .addrs
            .is_empty()
    );
    let pairing = consumer.begin_pairing(&invitation.text).await.unwrap();
    assert!(consumer.remote_services().await.unwrap().is_empty());
    confirm_both(&provider, &consumer, &pairing.id).await;

    let check = consumer.check_link(&provider.device_id()).await.unwrap();
    assert!(check.directory_error.is_none());
    assert!(!check.local.enabled && !check.remote.enabled);
    let history = consumer
        .link_history(&provider.device_id(), None)
        .await
        .unwrap();
    let control = history.samples.last().unwrap().route.as_ref().unwrap();
    assert_eq!(control.path, ConnectionPath::Direct);
    assert!(control.relay_host.is_none());
    let selected = history.open_paths.iter().find(|p| p.selected).unwrap();
    assert_eq!(selected.route.path, ConnectionPath::Direct);
    assert!(matches!(selected.route.ip_version, Some(4 | 6)));
    assert!(
        consumer
            .remote_directory(None, true)
            .await
            .unwrap()
            .is_empty()
    );

    let (target_address, target_task) = echo_target().await;
    let service = provider
        .create_service(CreateService {
            name: "回声".into(),
            rule: port_rule(target_address.to_string(), None),
            link_mode: LinkMode::Tcp,
            parallel: Default::default(),
        })
        .await
        .unwrap();
    share(&provider, &service, &consumer.device_id()).await;
    let provided = provider.provided_services().await.unwrap();
    assert_eq!(provided[0].shared_with[0].peer_id, consumer.device_id());
    assert!(
        provider
            .snapshot()
            .await
            .unwrap()
            .service_connections
            .is_empty()
    );
    let remote = consumer
        .remote_directory(Some(&provider.device_id()), true)
        .await
        .unwrap();
    assert_eq!(remote.len(), 1);
    assert_eq!(remote[0].id, service.id);
    assert_eq!(remote[0].link_mode, LinkMode::Tcp);
    consumer
        .set_device_alias(&provider.device_id(), "家里 NAS".into())
        .await
        .unwrap();
    provider
        .update_settings(UpdateSettings {
            node_name: Some("新的提供设备".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    consumer
        .update_settings(UpdateSettings {
            node_name: Some("新的访问设备".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            if consumer.devices().await.unwrap()[0].reported_name == "新的提供设备"
                && provider.devices().await.unwrap()[0].name == "新的访问设备"
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(consumer.devices().await.unwrap()[0].name, "家里 NAS");
    let restored = consumer
        .set_device_alias(&provider.device_id(), "".into())
        .await
        .unwrap();
    assert_eq!(restored.name, "新的提供设备");
    assert!(restored.alias.is_none());
    assert_eq!(provider.devices().await.unwrap()[0].name, "新的访问设备");
    // Both nodes share the host. The target already occupies the default port.
    let used = consumer
        .use_shared_service(single_target(&provider, &service, None))
        .await
        .unwrap();
    assert!(used.entries.is_empty());
    let conflict = &used.conflicts[0];
    assert_eq!(conflict.port, target_address.port());
    let request = single_target(&provider, &service, Some(conflict.suggested_port));
    let entry = consumer
        .use_shared_service(request.clone())
        .await
        .unwrap()
        .entries
        .remove(0);
    assert_eq!(
        entry.listen_addr,
        format!("127.0.0.1:{}", conflict.suggested_port)
    );
    assert_eq!(entry.status, EntryStatus::Listening);

    // No configured address on either node. Observe the old stream close before
    // connecting with the new policy, just as an application would.
    let mut tcp = TcpStream::connect(&entry.listen_addr).await.unwrap();
    tcp.write_u8(7).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(12), tcp.read_u8())
            .await
            .unwrap()
            .unwrap(),
        7
    );
    let view = consumer.snapshot().await.unwrap();
    assert_eq!(view.service_connections[0].path, Some(ConnectionPath::Tcp));
    // A manually selected TCP service must not inherit the control connection's IP path.
    let history = consumer
        .link_history(
            &provider.device_id(),
            Some((service.id.clone(), ServiceDirection::Outgoing)),
        )
        .await
        .unwrap();
    assert_eq!(history.tcp_carrier, locall_core::TcpCarrierState::Ready);
    let selected = history
        .open_paths
        .iter()
        .filter(|p| p.selected)
        .map(|p| p.route.path)
        .collect::<Vec<_>>();
    assert_eq!(selected, [ConnectionPath::Tcp]);
    // The path change itself records the first sample, before the next refresh.
    let route = history.samples.last().unwrap().route.as_ref().unwrap();
    assert_eq!(route.path, ConnectionPath::Tcp);
    assert!(route.relay_host.is_none());
    let access = view.service_connections[0].last_attempt.as_ref().unwrap();
    assert!(access.error.is_none());
    provider
        .update_service(
            &service.id,
            UpdateService {
                link_mode: Some(LinkMode::Udp),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    assert!(matches!(
        timeout(Duration::from_secs(3), tcp.read_u8()).await,
        Ok(Err(_))
    ));
    consumer.connect_entry(&entry.id).await.unwrap();
    let measurement = consumer
        .prepare_measurement(MeasurementRequest {
            target: MeasurementTarget::Entry {
                entry_id: entry.id.clone(),
            },
            mode: MeasurementMode::Quick,
        })
        .await
        .unwrap()
        .run(&CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert_measured_path(measurement, ConnectionPath::Direct, [SendProfile::Bbr3; 2]);
    let after_probe = consumer.snapshot().await.unwrap();
    let retained = after_probe.service_connections[0]
        .last_attempt
        .as_ref()
        .unwrap();
    assert_eq!(retained.at, access.at);
    assert!(retained.error.is_none());

    let mut stream = TcpStream::connect(&entry.listen_addr).await.unwrap();
    let bytes: Vec<_> = (0..131_072).map(|index| (index % 251) as u8).collect();
    stream.write_all(&bytes).await.unwrap();
    let mut received = vec![0; bytes.len()];
    timeout(Duration::from_secs(5), stream.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, bytes);
    let incoming = provider.snapshot().await.unwrap().service_connections;
    let connection = &incoming[0];
    assert_eq!(connection.direction, ServiceDirection::Incoming);
    assert_eq!(connection.state, ServiceConnectionState::Connected);
    assert_eq!(connection.active_flows, 1);
    assert_eq!(connection.path, Some(ConnectionPath::Direct));
    assert!(connection.quality.as_ref().unwrap().rtt_ms > 0.0);
    let total = bytes.len() as u64 + 1; // Include the byte echoed over TCP before switching.
    assert_eq!(connection.traffic.sent_bytes, total);
    assert_eq!(connection.traffic.received_bytes, total);
    assert!(connection.traffic.rate.is_none());

    sleep(Duration::from_millis(1050)).await;
    stream.write_all(b"rate").await.unwrap();
    let mut sample = [0; 4];
    timeout(Duration::from_secs(3), stream.read_exact(&mut sample))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&sample, b"rate");
    let incoming = provider.snapshot().await.unwrap().service_connections;
    assert!(incoming[0].traffic.rate.unwrap().sent_bytes_per_second > 0);

    // Closing a local client with an unread echo resets that TCP stream, not the peer.
    let mut aborted = TcpStream::connect(&entry.listen_addr).await.unwrap();
    aborted.write_all(b"unread echo").await.unwrap();
    assert!(
        timeout(Duration::from_secs(3), aborted.peek(&mut [0; 1]))
            .await
            .unwrap()
            .unwrap()
            > 0
    );
    drop(aborted);
    timeout(Duration::from_secs(3), async {
        while consumer.snapshot().await.unwrap().active_flows > 1 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        consumer.entries().await.unwrap()[0].last_error.is_none(),
        "a local TCP reset must not be reported as peer failure"
    );
    drop(stream);
    timeout(Duration::from_secs(3), async {
        loop {
            let incoming = provider.snapshot().await.unwrap().service_connections;
            if incoming[0].active_flows == 0 {
                assert_eq!(incoming[0].state, ServiceConnectionState::Connected);
                assert!((total + 4..=total + 15).contains(&incoming[0].traffic.sent_bytes));
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let mut stream = TcpStream::connect(&entry.listen_addr).await.unwrap();
    stream.write_all(b"ready").await.unwrap();
    timeout(Duration::from_secs(3), stream.read_exact(&mut [0; 5]))
        .await
        .unwrap()
        .unwrap();

    provider
        .set_grant(&service.id, &consumer.device_id(), None)
        .await
        .unwrap();
    assert!(
        provider.provided_services().await.unwrap()[0]
            .shared_with
            .is_empty()
    );
    assert!(
        provider
            .snapshot()
            .await
            .unwrap()
            .service_connections
            .is_empty()
    );
    let closed = timeout(Duration::from_secs(3), stream.read(&mut [0; 1]))
        .await
        .unwrap();
    assert!(
        matches!(closed, Ok(0) | Err(_)),
        "revoked stream stayed open"
    );
    timeout(Duration::from_secs(3), async {
        while !consumer.entries().await.unwrap().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the empty authorized directory must withdraw the previous listener");
    assert!(TcpStream::connect(&entry.listen_addr).await.is_err());
    let denied = consumer
        .use_shared_service(request.clone())
        .await
        .err()
        .unwrap();
    assert_eq!(denied.code, "GRANT_REQUIRED");
    share(&provider, &service, &consumer.device_id()).await;
    let entry = consumer
        .use_shared_service(request)
        .await
        .unwrap()
        .entries
        .remove(0);
    let mut recovered = TcpStream::connect(&entry.listen_addr).await.unwrap();
    recovered.write_all(b"recovered").await.unwrap();
    let mut reply = [0; 9];
    timeout(Duration::from_secs(5), recovered.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&reply, b"recovered");
    assert!(consumer.entries().await.unwrap()[0].last_error.is_none());

    // A paused listener must stop accepting and close its existing flows.
    let paused = consumer
        .update_entry(
            &entry.id,
            locall_core::UpdateEntry {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(paused.status, EntryStatus::Stopped);
    assert!(TcpStream::connect(&entry.listen_addr).await.is_err());
    assert!(matches!(
        timeout(Duration::from_secs(3), recovered.read_u8()).await,
        Ok(Err(_))
    ));

    consumer.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
    consumer.delete_device(&provider.device_id()).await.unwrap();
    assert!(consumer.entries().await.unwrap().is_empty());
    let old = consumer
        .receive_pairing_status(&provider.device_id(), &pairing.id, true, true)
        .await
        .unwrap_err();
    assert_eq!(old.code, "PAIRING_ENDED");
    assert!(consumer.devices().await.unwrap().is_empty());
    target_task.abort();
}

#[tokio::test]
async fn direct_address_pairs_recovers_and_serves_in_both_directions() {
    use locall_core::{FixedAddressState, PathAction, TcpCarrierState, TcpStage};
    let directories = tempfile::tempdir().unwrap();
    let port = free_port();
    let settings = |port| UpdateSettings {
        lan_discovery: Some(false),
        direct_port: Some(port),
        ..Default::default()
    };
    let a = private_node(&directories.path().join("a"), "listener", settings(port)).await;
    let b = private_node(&directories.path().join("b"), "dialer", settings(0)).await;
    let report = a.link_report().await.unwrap();
    for addresses in [report.udp_listen_addresses, report.tcp_listen_addresses] {
        assert!(
            addresses
                .iter()
                .any(|address| address.ends_with(&format!(":{port}")))
        );
    }
    let host = format!("127.0.0.1:{port}");
    a.open_pairing_window().await.unwrap();
    let pairing = b.pair_by_address(&host).await.unwrap();
    assert!(b.devices().await.unwrap().is_empty());

    // Pause automatic synchronization and deliver one PairSync exchange.
    // The listener's commit reaches the dialer, but the final reply is lost.
    b.stop_runtime().await.unwrap();
    a.stop_runtime().await.unwrap();
    confirm_codes(&a, &b, &pairing.id).await;
    let listener = a
        .receive_pairing_status(&b.device_id(), &pairing.id, true, false)
        .await
        .unwrap();
    let dialer = b
        .receive_pairing_status(
            &a.device_id(),
            &pairing.id,
            listener.local_confirmed,
            listener.local_committed,
        )
        .await
        .unwrap();
    assert_eq!(listener.state, PairingState::WaitingPeer);
    assert!(a.devices().await.unwrap().is_empty());
    assert_eq!(dialer.state, PairingState::Completed);
    assert_eq!(
        b.devices().await.unwrap()[0].fixed_addresses,
        std::slice::from_ref(&host)
    );

    // The first authenticated directory request must finish the pairing.
    a.start_runtime().await.unwrap();
    b.start_runtime().await.unwrap();
    let check = b.check_link(&a.device_id()).await.unwrap();
    assert!(check.directory_error.is_none(), "{check:?}");
    assert_eq!(
        a.pairing(&pairing.id).await.unwrap().state,
        PairingState::Completed
    );
    let peer = &a.devices().await.unwrap()[0];
    assert!(peer.fixed_addresses.is_empty());
    assert_eq!(peer.name, "dialer");
    // Recovery can select a different UDP interface. Verify the exact address
    // after dialing the listener again with the existing pairing.
    assert_eq!(b.pair_by_address(&host).await.unwrap().id, pairing.id);
    let check = b.check_link(&a.device_id()).await.unwrap();
    assert_eq!(
        check.fixed_addresses[0].state,
        FixedAddressState::Verified,
        "{check:?}"
    );
    let devices = b.devices().await.unwrap();
    assert_eq!(devices[0].name, "listener");
    assert_eq!(devices[0].fixed_addresses, std::slice::from_ref(&host));

    // Dial a hostname, then add the literal address to the same pairing.
    b.stop_runtime().await.unwrap();
    let direct = format!("localhost:{port}");
    b.set_device_addresses(
        &a.device_id(),
        vec![
            direct.clone(),
            direct.to_uppercase(),
            format!("[::1]:{port}"),
        ],
    )
    .await
    .unwrap();
    b.start_runtime().await.unwrap();
    let check = b.check_link(&a.device_id()).await.unwrap();
    assert!(check.directory_error.is_none(), "{check:?}");
    assert_eq!(b.pair_by_address(&host).await.unwrap().id, pairing.id);
    assert_eq!(
        b.devices().await.unwrap()[0].fixed_addresses,
        [direct, format!("[::1]:{port}"), host]
    );

    let (target, task) = echo_target().await;
    for (provider, consumer) in [(&a, &b), (&b, &a)] {
        let service = provider
            .create_service(CreateService {
                name: "Echo".into(),
                rule: port_rule(target.to_string(), None),
                link_mode: LinkMode::Tcp,
                parallel: locall_core::Parallelism::Dual,
            })
            .await
            .unwrap();
        share(provider, &service, &consumer.device_id()).await;
        let entry = consumer
            .use_shared_service(single_target(provider, &service, Some(free_port())))
            .await
            .unwrap()
            .entries
            .remove(0);
        let mut client = TcpStream::connect(&entry.listen_addr).await.unwrap();
        client.write_u8(42).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), client.read_u8())
                .await
                .unwrap()
                .unwrap(),
            42
        );
        verify_ports(consumer, &service.id, &mut client, 2).await;
        let history = consumer
            .link_history(
                &provider.device_id(),
                Some((service.id.clone(), ServiceDirection::Outgoing)),
            )
            .await
            .unwrap();
        assert_eq!(history.tcp_carrier, TcpCarrierState::Ready);
        let attempt = history.tcp_attempt.unwrap();
        assert_eq!(attempt.stage, TcpStage::Validated);
        // Probe the other family with an active aggregated stream. The probe
        // must neither redirect the stream nor replace the shared carrier.
        let selected = history.open_paths.iter().find(|p| p.selected).unwrap();
        let (other_family, version) = match selected.route.ip_version.unwrap() {
            4 => (PathAction::TryTcp6, 6),
            _ => (PathAction::TryTcp4, 4),
        };
        consumer
            .path_action(&history.routing.unwrap().session, other_family)
            .await
            .unwrap();
        let history = consumer
            .link_history(
                &provider.device_id(),
                Some((service.id, ServiceDirection::Outgoing)),
            )
            .await
            .unwrap();
        let probe = history.tcp_attempt.unwrap();
        assert_eq!(probe.stage, TcpStage::Probed);
        assert_eq!(probe.ip_version, Some(version));
        assert_eq!(
            history.open_paths.iter().find(|p| p.selected).unwrap().id,
            selected.id
        );
        assert!(
            history
                .open_paths
                .iter()
                .any(|p| p.route.path == ConnectionPath::Tcp
                    && p.route.ip_version == Some(version)
                    && p.selectable
                    && !p.selected)
        );
        client.write_u8(76).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(3), client.read_u8())
                .await
                .unwrap()
                .unwrap(),
            76
        );
    }
    b.stop_runtime().await.unwrap();
    a.stop_runtime().await.unwrap();
    task.abort();
}

async fn verify_ports(node: &Node, service: &str, stream: &mut TcpStream, count: usize) -> u64 {
    let describe = |paths: &locall_core::ServicePaths| {
        let selected = paths
            .open_paths
            .iter()
            .find(|p| p.selected)
            .map(|p| match p.route.path {
                ConnectionPath::Direct => "UDP",
                ConnectionPath::Tcp => "TCP",
                ConnectionPath::Relay => "relay",
            });
        let route = &paths.routing;
        format!(
            "service={service} mode={:?} selected={} pairs={}/{} retry_ms={:?} ports={:?}",
            route.mode,
            selected.unwrap_or("none"),
            route.ports.len(),
            count,
            route.port_retry_in_ms,
            route.ports
        )
    };
    let read = || async {
        node.service_paths()
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.service_id == service)
            .unwrap_or_else(|| {
                panic!("service {service} lost its connection while checking {count} port pairs")
            })
    };
    let mut paths = read().await;
    timeout(Duration::from_secs(8), async {
        while paths.routing.ports.len() != count {
            sleep(Duration::from_millis(40)).await;
            paths = read().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("waiting for port pairs: {}", describe(&paths)));
    let ports = &paths.routing.ports;
    if paths.routing.mode == LinkMode::Tcp {
        for port in ports {
            let tcp = port.tcp.as_ref().expect("per-socket counters");
            assert_eq!(tcp.dropped_packets, 0);
            #[cfg(target_os = "linux")]
            assert!(
                tcp.socket
                    .as_ref()
                    .is_some_and(|s| s.congestion_window_bytes > 0)
            );
        }
    }
    assert_eq!(
        ports
            .iter()
            .map(|p| (p.local_port, p.remote_port))
            .collect::<std::collections::HashSet<_>>()
            .len(),
        count,
        "duplicate port pairs: {}",
        describe(&paths)
    );
    // A single ordered application stream shares the same service connection.
    let bytes = (0..(1024 * 1024))
        .map(|n| (n % 251) as u8)
        .collect::<Vec<_>>();
    let mut echoed = vec![0; bytes.len()];
    let (mut reader, mut writer) = stream.split();
    let echo = timeout(Duration::from_secs(8), async {
        tokio::try_join!(writer.write_all(&bytes), reader.read_exact(&mut echoed))
    })
    .await;
    assert!(
        matches!(echo, Ok(Ok(_))) && bytes == echoed,
        "single-stream echo failed ({echo:?}): {}",
        describe(&paths)
    );
    let after = read().await;
    assert_eq!(
        after.routing.ports.len(),
        count,
        "after echo: {}",
        describe(&after)
    );
    // Count actual data, not a path validation packet or keep-alive.
    let carrying_data = ports
        .iter()
        .filter(|before| {
            after.routing.ports.iter().any(|p| {
                p.id == before.id
                    && p.sent_bytes > before.sent_bytes + 4096
                    && p.received_bytes > before.received_bytes + 4096
            })
        })
        .count();
    assert!(
        carrying_data >= 2,
        "single stream did not spread over the open ports: {}",
        describe(&after)
    );
    bytes.len() as u64
}

#[tokio::test]
async fn services_keep_independent_connections_and_share_a_tcp_carrier() {
    use locall_core::{PathAction, PathStrategy, TcpStage};
    async fn echo(client: &mut TcpStream, byte: u8) {
        timeout(Duration::from_secs(5), async {
            client.write_u8(byte).await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), byte);
        })
        .await
        .unwrap_or_else(|_| panic!("service echo {byte} timed out"));
    }

    async fn expect_paths(
        node: &Node,
        peer: &str,
        direction: ServiceDirection,
        expected: &[(&str, ConnectionPath)],
    ) {
        let result = timeout(Duration::from_secs(8), async {
            loop {
                let snapshot = node.snapshot().await.unwrap();
                let paths: Vec<_> = snapshot
                    .service_connections
                    .iter()
                    .filter(|connection| connection.state == ServiceConnectionState::Connected)
                    .collect();
                if paths.len() == expected.len()
                    && expected.iter().all(|(service, path)| {
                        paths.iter().any(|connection| {
                            connection.peer_id == peer
                                && connection.service_id == *service
                                && connection.direction == direction
                                && connection.path.as_ref() == Some(path)
                        })
                    })
                {
                    return;
                }
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await;
        if result.is_err() {
            let actual = node.snapshot().await.unwrap().service_connections;
            panic!("{direction:?}: expected {expected:?}, got {actual:?}");
        }
    }

    let directories = tempfile::tempdir().unwrap();
    // Keep both source ports reserved until the TCP attempt. Only one TCP
    // carrier can use this address pair, even with multiple service sessions.
    let ports = [(); 2].map(|_| {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        #[cfg(unix)]
        socket.set_reuseport(true).unwrap();
        socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
        socket
    });
    let tcp_settings = ports.each_ref().map(|socket| UpdateTcp {
        bind: Some(Some(socket.local_addr().unwrap())),
        ..Default::default()
    });
    let provider_dir = directories.path().join("provider");
    let consumer_dir = directories.path().join("consumer");
    let settings = |tcp, up, down| UpdateSettings {
        tcp: Some(tcp),
        transport: Some(UpdateTransport {
            congestion: Some(Congestion::Brutal),
            upload_mbps: Some(up),
            download_mbps: Some(down),
            loss_compensation: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };
    let (provider, consumer) = tokio::join!(
        private_node(&provider_dir, "提供设备", settings(tcp_settings[0], 90, 50)),
        private_node(&consumer_dir, "访问设备", settings(tcp_settings[1], 40, 60)),
    );
    let provider_id = provider.device_id();
    let consumer_id = consumer.device_id();
    let invitation = provider.create_invitation().await.unwrap();
    let pairing = consumer.begin_pairing(&invitation.text).await.unwrap();
    confirm_both(&provider, &consumer, &pairing.id).await;

    let (target, target_task) = echo_target().await;
    let mut entries = Vec::new();
    use locall_core::Parallelism;
    for (name, link_mode, parallel) in [
        ("自动", LinkMode::Auto, Parallelism::Quad),
        ("备份", LinkMode::Tcp, Parallelism::Quad),
        ("文件", LinkMode::Tcp, Parallelism::Single),
    ] {
        let service = provider
            .create_service(CreateService {
                name: name.into(),
                rule: port_rule(target.to_string(), None),
                link_mode,
                parallel,
            })
            .await
            .unwrap();
        share(&provider, &service, &consumer_id).await;
        entries.push(
            consumer
                .use_shared_service(single_target(&provider, &service, Some(free_port())))
                .await
                .unwrap()
                .entries
                .remove(0),
        );
    }
    let [automatic, first_tcp, second_tcp]: [locall_core::Entry; 3] = entries.try_into().unwrap();

    provider
        .service_transport(
            first_tcp.service_id.clone(),
            None,
            Some(UpdateServiceTuning {
                tcp_congestion: Some(Some(locall_core::ReliableCongestion::Bbr3)),
                ..Default::default()
            }),
        )
        .await
        .unwrap();

    provider
        .service_transport(
            automatic.service_id.clone(),
            None,
            Some(UpdateServiceTuning {
                upload_mbps: Some(Some(35)),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    consumer
        .service_transport(
            automatic.service_id.clone(),
            Some(provider_id.clone()),
            Some(UpdateServiceTuning {
                upload_mbps: Some(Some(70)),
                ..Default::default()
            }),
        )
        .await
        .unwrap();

    let mut udp = TcpStream::connect(&automatic.listen_addr).await.unwrap();
    let mut backup = TcpStream::connect(&first_tcp.listen_addr).await.unwrap();
    let mut another_backup = TcpStream::connect(&first_tcp.listen_addr).await.unwrap();
    let mut files = TcpStream::connect(&second_tcp.listen_addr).await.unwrap();
    tokio::join!(
        echo(&mut udp, 1),
        echo(&mut backup, 2),
        echo(&mut another_backup, 3),
        echo(&mut files, 4),
    );
    let expected = [
        (automatic.service_id.as_str(), ConnectionPath::Direct),
        (second_tcp.service_id.as_str(), ConnectionPath::Tcp),
        (first_tcp.service_id.as_str(), ConnectionPath::Tcp),
    ];
    tokio::join!(
        expect_paths(
            &consumer,
            &provider_id,
            ServiceDirection::Outgoing,
            &expected
        ),
        expect_paths(
            &provider,
            &consumer_id,
            ServiceDirection::Incoming,
            &expected
        ),
    );
    tokio::join!(echo(&mut backup, 5), echo(&mut another_backup, 6));
    verify_ports(&consumer, &automatic.service_id, &mut udp, 4).await;
    let bulk_bytes = verify_ports(&consumer, &first_tcp.service_id, &mut backup, 4).await;

    // Opening three more sockets must preserve the primary carrier's negotiation.
    let mut attempts = Vec::new();
    for entry in [&first_tcp, &second_tcp] {
        let history = consumer
            .link_history(
                &provider_id,
                Some((entry.service_id.clone(), ServiceDirection::Outgoing)),
            )
            .await
            .unwrap();
        if let Some(attempt) = history.tcp_attempt {
            assert_eq!(attempt.stage, locall_core::TcpStage::Validated);
            assert!(attempt.timings.validate_ms.is_some());
            attempts.push(attempt);
        }
    }
    let tcp = attempts.iter().find(|a| !a.reused).unwrap();
    assert!(tcp.timings.exchange_ms.is_some() && tcp.timings.sync_ms.is_some());
    assert!(tcp.timings.connect_ms.is_some() && tcp.timings.handshake_ms.is_some());
    assert!(
        tcp.families
            .iter()
            .any(|f| f.stage == locall_core::TcpStage::Ready
                && Some(f.ip_version) == tcp.ip_version
                && f.error.is_none())
    );

    let outgoing = || {
        consumer.link_history(
            &provider_id,
            Some((automatic.service_id.clone(), ServiceDirection::Outgoing)),
        )
    };
    let incoming = || {
        provider.link_history(
            &consumer_id,
            Some((automatic.service_id.clone(), ServiceDirection::Incoming)),
        )
    };
    let history = outgoing().await.unwrap();
    let primary = history.open_paths.iter().find(|p| p.selected).unwrap();
    let direct = primary.id.clone();
    let family = primary.route.ip_version;
    let routing = history.routing.unwrap();
    assert_eq!(routing.preference.strategy, PathStrategy::Latency);
    let client = routing.session;
    let server = incoming().await.unwrap().routing.unwrap().session;
    let fixed = async |addresses: Vec<String>| {
        for (local, peer) in [(&consumer, &provider_id), (&provider, &consumer_id)] {
            local
                .set_device_addresses(peer, addresses.clone())
                .await
                .unwrap();
        }
    };
    fixed(vec!["127.0.0.1".into()]).await;
    let no_v6 = consumer
        .path_action(&client, PathAction::TryTcp6)
        .await
        .unwrap_err();
    assert_eq!(no_v6.code, "TCP_NO_ADDRESS");

    // A stalled IPv6 dial on one service cannot hold up another service
    // reusing its live IPv4 carrier.
    let stall = TcpListener::bind("[::1]:0").await.unwrap();
    fixed(vec![stall.local_addr().unwrap().to_string()]).await;
    let tcp_session = consumer
        .link_history(
            &provider_id,
            Some((second_tcp.service_id.clone(), ServiceDirection::Outgoing)),
        )
        .await
        .unwrap()
        .routing
        .unwrap()
        .session;
    consumer
        .path_action(&client, PathAction::TryTcp4)
        .await
        .unwrap();
    let previous = outgoing().await.unwrap().tcp_attempt.unwrap();
    let slow = consumer.path_action(&client, PathAction::TryTcp6);
    let concurrent = async {
        let _accepted = stall.accept().await.unwrap();
        // The service must expose the connected socket while the peer is
        // still silent, even when another service has a working IPv4 path.
        let progress = timeout(Duration::from_secs(1), async {
            loop {
                let attempt = outgoing().await.unwrap().tcp_attempt.unwrap();
                if attempt.stage == TcpStage::Connected {
                    break attempt;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("service did not show the pending TCP handshake");
        assert_eq!(progress.ip_version, Some(6));
        assert!(progress.timings.connect_ms.is_some());
        consumer
            .path_action(&tcp_session, PathAction::TryTcp4)
            .await
            .unwrap()
    };
    let reused = tokio::select! {
        result = slow => panic!("IPv6 unexpectedly finished: {result:?}"),
        result = timeout(Duration::from_secs(3), concurrent) => result,
    };
    reused.expect("reuse was queued behind a stalled TCP dial");
    let restored = outgoing().await.unwrap().tcp_attempt.unwrap();
    assert_eq!(restored.at, previous.at);
    assert!(restored.reused && restored.timings.connect_ms.is_none());
    fixed(vec![]).await;
    let action = match family {
        Some(6) => PathAction::TryUdp6,
        Some(4) => PathAction::TryUdp4,
        _ => panic!("expected a direct UDP path"),
    };
    let udp_probe = provider.path_action(&server, action).await.unwrap();
    assert_eq!(udp_probe.selected.as_ref(), Some(&direct));
    assert_eq!(udp_probe.probes[0].path_id, direct);
    let trial = provider
        .path_action(&server, PathAction::TryUdpNew)
        .await
        .unwrap();
    assert_eq!(trial.selected.as_ref(), Some(&direct));
    let fresh = trial.probes[0].path_id.clone();
    assert_ne!(fresh, direct);
    for history in [outgoing().await.unwrap(), incoming().await.unwrap()] {
        let trial = history.open_paths.iter().find(|p| p.id == fresh).unwrap();
        assert!(trial.selectable && !trial.selected);
        assert_eq!(trial.route.ip_version, family);
    }
    for path_id in [fresh, direct.clone()] {
        let selection = consumer
            .path_action(
                &client,
                PathAction::Select {
                    path_id: path_id.clone(),
                },
            )
            .await
            .unwrap();
        assert_eq!(selection.selected, Some(path_id.clone()));
        assert!(
            incoming()
                .await
                .unwrap()
                .open_paths
                .iter()
                .any(|p| p.selected && p.id == path_id)
        );
    }
    // Clearing a manual selection may pick a faster address. A probe must
    // preserve whichever path was selected, independent of loopback timings.
    let automatic_path = consumer
        .path_action(&client, PathAction::Auto)
        .await
        .unwrap()
        .selected
        .unwrap();
    let check = consumer
        .path_action(&client, PathAction::TryTcp)
        .await
        .unwrap();
    assert_eq!(check.selected.as_ref(), Some(&automatic_path));
    assert!(check.probes[0].rtt_ms.unwrap() > 0.);
    let tcp = check.probes[0].path_id.clone();
    let preferred = provider
        .path_action(
            &server,
            PathAction::Prefer {
                strategy: PathStrategy::Tcp,
            },
        )
        .await
        .unwrap();
    assert_eq!(preferred.selected.as_ref(), Some(&tcp));
    assert_eq!(
        consumer
            .path_action(&client, PathAction::TryRelay)
            .await
            .unwrap_err()
            .code,
        "RELAY_LINK_UNAVAILABLE"
    );
    let history = outgoing().await.unwrap();
    assert_eq!(
        history.routing.unwrap().preference.strategy,
        PathStrategy::Tcp
    );
    assert!(history.open_paths.iter().any(|p| p.selected && p.id == tcp));
    consumer
        .path_action(
            &client,
            PathAction::Prefer {
                strategy: PathStrategy::Bandwidth,
            },
        )
        .await
        .unwrap();
    let review = provider
        .path_action(&server, PathAction::Optimize)
        .await
        .unwrap();
    assert!(review.waiting_for_traffic && review.probes.is_empty());
    assert_eq!(review.selected.as_ref(), Some(&direct));
    assert!(
        outgoing()
            .await
            .unwrap()
            .open_paths
            .iter()
            .any(|p| p.selected && p.id == direct)
    );
    let saved = incoming().await.unwrap().routing.unwrap().preference;
    assert_eq!(saved.strategy, PathStrategy::Bandwidth);
    assert!(saved.temporary.is_none());
    consumer
        .path_action(
            &client,
            PathAction::Pin {
                path_id: tcp.clone(),
            },
        )
        .await
        .unwrap();
    // This pair has no relay. A preference survives a rebind and never displaces a pin.
    provider
        .path_action(
            &server,
            PathAction::Prefer {
                strategy: PathStrategy::Relay,
            },
        )
        .await
        .unwrap();
    assert!(
        incoming()
            .await
            .unwrap()
            .open_paths
            .iter()
            .any(|p| p.id == tcp && p.selected)
    );
    echo(&mut udp, 21).await;
    let result = provider
        .path_action(&server, PathAction::Optimize)
        .await
        .unwrap();
    assert!(result.probes.iter().filter(|p| p.rtt_ms.is_some()).count() >= 2);
    assert_eq!(result.selected.as_ref(), Some(&tcp));
    assert!(
        outgoing()
            .await
            .unwrap()
            .routing
            .unwrap()
            .preference
            .temporary
            .is_none()
    );
    provider
        .path_action(
            &server,
            PathAction::Select {
                path_id: direct.clone(),
            },
        )
        .await
        .unwrap();
    let history = outgoing().await.unwrap();
    let preference = history.routing.unwrap().preference;
    assert_eq!(preference.pinned.unwrap().path, ConnectionPath::Tcp);
    assert_eq!(preference.temporary, Some(direct));
    echo(&mut udp, 22).await;

    let request = || MeasurementRequest {
        target: MeasurementTarget::SharedService {
            service_id: first_tcp.service_id.clone(),
            peer_id: consumer_id.clone(),
        },
        mode: MeasurementMode::Quick,
    };
    let measurement = provider.prepare_measurement(request()).await.unwrap();
    assert!(provider.measurement_busy().await);
    assert_eq!(
        provider
            .prepare_measurement(request())
            .await
            .err()
            .unwrap()
            .code,
        "MEASUREMENT_BUSY"
    );
    let measurement = measurement
        .run(&CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert!(!provider.measurement_busy().await);
    assert_eq!(measurement.download.active_paths, 4);
    assert_eq!(measurement.upload.active_paths, 4);
    assert_measured_path(
        measurement,
        ConnectionPath::Tcp,
        [SendProfile::Bbr3, SendProfile::Cubic],
    );
    for (node, target_mbps) in [(&provider, 35), (&consumer, 50)] {
        let quality = node
            .snapshot()
            .await
            .unwrap()
            .service_connections
            .into_iter()
            .find(|c| c.service_id == automatic.service_id)
            .unwrap()
            .quality
            .unwrap();
        assert_eq!(
            quality.sender,
            SendProfile::Brutal {
                target_mbps,
                loss_compensation: false
            }
        );
        assert_eq!(quality.pacing_bps, Some(u64::from(target_mbps) * 1_000_000));
    }
    // Update just one consumer policy with live flows on the same peer.
    consumer
        .service_transport(
            automatic.service_id.clone(),
            Some(provider_id.clone()),
            Some(UpdateServiceTuning {
                congestion: Some(Some(Congestion::Bbr3)),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(3), udp.read_u8()).await,
        Ok(Err(_))
    ));
    let mut udp = TcpStream::connect(&automatic.listen_addr).await.unwrap();
    tokio::join!(echo(&mut udp, 11), echo(&mut files, 12));
    let mut restored = expected;
    restored[0].1 = ConnectionPath::Tcp;
    expect_paths(
        &consumer,
        &provider_id,
        ServiceDirection::Outgoing,
        &restored,
    )
    .await;
    assert_eq!(
        consumer
            .path_action(&client, PathAction::Auto)
            .await
            .unwrap_err()
            .code,
        "PATH_SESSION_GONE"
    );
    let server = incoming().await.unwrap().routing.unwrap().session;
    provider
        .path_action(&server, PathAction::Auto)
        .await
        .unwrap();
    let saved = outgoing().await.unwrap().routing.unwrap().preference;
    assert!(saved.pinned.is_none());
    assert_eq!(saved.strategy, PathStrategy::Relay);
    let outgoing = consumer.snapshot().await.unwrap().service_connections;
    let updated = outgoing
        .iter()
        .find(|c| c.service_id == automatic.service_id)
        .unwrap();
    assert_eq!(updated.quality.as_ref().unwrap().sender, SendProfile::Bbr3);
    let snapshot = provider.snapshot().await.unwrap();
    let usage = snapshot
        .service_connections
        .iter()
        .find(|connection| connection.service_id == first_tcp.service_id)
        .unwrap();
    assert_eq!(usage.active_flows, 2);
    assert_eq!(usage.traffic.sent_bytes, 4 + bulk_bytes);
    assert_eq!(usage.traffic.received_bytes, 4 + bulk_bytes);

    provider
        .set_grant(&first_tcp.service_id, &consumer_id, None)
        .await
        .unwrap();
    for stream in [&mut backup, &mut another_backup] {
        let closed = timeout(Duration::from_secs(3), stream.read(&mut [0; 1]))
            .await
            .expect("both streams of the revoked service should close");
        assert!(matches!(closed, Ok(0) | Err(_)));
    }
    tokio::join!(echo(&mut udp, 7), echo(&mut files, 8));
    tokio::join!(
        expect_paths(
            &consumer,
            &provider_id,
            ServiceDirection::Outgoing,
            &expected[..2]
        ),
        expect_paths(
            &provider,
            &consumer_id,
            ServiceDirection::Incoming,
            &expected[..2]
        ),
    );

    // A policy change only ends this service. Reuse its grant and local entry.
    provider
        .update_service(
            &second_tcp.service_id,
            UpdateService {
                link_mode: Some(LinkMode::Udp),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(3), files.read(&mut [0; 1]))
            .await
            .unwrap(),
        Ok(0) | Err(_)
    ));
    let mut files = TcpStream::connect(&second_tcp.listen_addr).await.unwrap();
    tokio::join!(echo(&mut udp, 9), echo(&mut files, 10));
    let incoming = provider.snapshot().await.unwrap().service_connections;
    let files_usage = incoming
        .iter()
        .find(|s| s.service_id == second_tcp.service_id)
        .unwrap();
    assert_eq!(files_usage.link_mode, Some(LinkMode::Udp));
    let forced = consumer
        .link_history(
            &provider_id,
            Some((second_tcp.service_id.clone(), ServiceDirection::Outgoing)),
        )
        .await
        .unwrap();
    let session = forced.routing.unwrap().session;
    for action in [PathAction::TryTcp, PathAction::TryRelay] {
        assert_eq!(
            consumer
                .path_action(&session, action)
                .await
                .unwrap_err()
                .code,
            "PATH_EXCLUDED"
        );
    }
    assert_eq!(files_usage.traffic.sent_bytes, 4);
    expect_paths(
        &consumer,
        &provider_id,
        ServiceDirection::Outgoing,
        &[
            (automatic.service_id.as_str(), ConnectionPath::Direct),
            (second_tcp.service_id.as_str(), ConnectionPath::Direct),
        ],
    )
    .await;

    consumer.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
    target_task.abort();
}

#[tokio::test]
async fn enabled_entries_recover_without_management_polling() {
    use locall_core::{PeerConnectionState, UpdateEntry};
    let directories = tempfile::tempdir().unwrap();
    let provider = node(&directories.path().join("provider"), "提供设备").await;
    let consumer = node(&directories.path().join("consumer"), "访问设备").await;
    let invitation = provider.create_invitation().await.unwrap();
    let pairing = consumer.begin_pairing(&invitation.text).await.unwrap();
    confirm_both(&provider, &consumer, &pairing.id).await;
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = provider
        .create_service(CreateService {
            name: "后台共享".into(),
            rule: port_rule(target.local_addr().unwrap().to_string(), None),
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
        })
        .await
        .unwrap();
    share(&provider, &service, &consumer.device_id()).await;
    let entry = consumer
        .use_shared_service(single_target(&provider, &service, Some(free_port())))
        .await
        .unwrap()
        .entries
        .remove(0);

    drop(target);
    let mut probe = TcpStream::connect(&entry.listen_addr).await.unwrap();
    probe.write_all(b"probe").await.unwrap();
    let _ = timeout(Duration::from_secs(3), probe.read(&mut [0; 1]))
        .await
        .unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            if consumer.entries().await.unwrap().iter().any(|entry| {
                entry
                    .last_error
                    .as_ref()
                    .is_some_and(|error| error.code == "TARGET_UNAVAILABLE")
            }) {
                break;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("target failure must stay a service error");
    let incoming = provider.snapshot().await.unwrap().service_connections;
    let failed = &incoming[0];
    assert_eq!(failed.active_flows, 0);
    assert_eq!(failed.state, ServiceConnectionState::Connected);
    assert_eq!(
        failed
            .last_attempt
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .code,
        "TARGET_UNAVAILABLE"
    );
    assert_eq!(failed.traffic.received_bytes, 0);
    assert!(
        consumer
            .snapshot()
            .await
            .unwrap()
            .connections
            .iter()
            .any(|peer| peer.state == PeerConnectionState::Connected)
    );

    provider.stop_runtime().await.unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let peers = consumer.snapshot().await.unwrap().connections;
            if peers.iter().any(|p| {
                p.peer_id == provider.device_id() && p.state != PeerConnectionState::Connected
            }) && consumer
                .remote_services()
                .await
                .unwrap()
                .iter()
                .all(|s| !s.available)
            {
                break;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("a closed connection must invalidate live directory availability");

    consumer
        .update_entry(
            &entry.id,
            UpdateEntry {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    consumer
        .update_settings(UpdateSettings {
            transport: Some(UpdateTransport {
                congestion: Some(Congestion::Cubic),
                relay_congestion: Some(locall_core::ReliableCongestion::Bbr3),
                stream_window_mib: Some(12),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    let view = consumer.snapshot().await.unwrap();
    assert_eq!(view.network.network_pending, [NetworkSetting::Transport]);
    assert_eq!(
        view.network.active_transport.unwrap().congestion,
        Congestion::Bbr3
    );
    consumer.stop_runtime().await.unwrap();
    consumer.start_runtime().await.unwrap();
    let view = consumer.snapshot().await.unwrap();
    assert!(view.network.network_pending.is_empty());
    let active = view.network.active_transport.unwrap();
    assert_eq!(active.congestion, Congestion::Cubic);
    assert_eq!(
        active.tcp_congestion,
        locall_core::ReliableCongestion::Cubic
    );
    assert_eq!(
        active.relay_congestion,
        locall_core::ReliableCongestion::Bbr3
    );
    assert_eq!(active.stream_window_mib, 12);
    assert!(
        view.connections
            .iter()
            .all(|p| p.state == PeerConnectionState::Disconnected && p.last_seen_at.is_none())
    );
    assert!(
        consumer
            .remote_services()
            .await
            .unwrap()
            .iter()
            .all(|s| !s.available)
    );

    provider.start_runtime().await.unwrap();
    // Local-only test fixture supplies the fresh hint normally supplied by iroh discovery.
    let address = decode_invitation(&provider.create_invitation().await.unwrap().text)
        .unwrap()
        .endpoint;
    consumer
        .set_device_addresses(
            &provider.device_id(),
            address.ip_addrs().map(ToString::to_string).collect(),
        )
        .await
        .unwrap();
    consumer
        .update_entry(
            &entry.id,
            UpdateEntry {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    consumer.network_changed().await;
    timeout(Duration::from_secs(6), async {
        loop {
            if consumer
                .remote_services()
                .await
                .unwrap()
                .iter()
                .any(|s| s.id == service.id && s.available)
                && consumer
                    .snapshot()
                    .await
                    .unwrap()
                    .connections
                    .iter()
                    .any(|p| p.state == PeerConnectionState::Connected)
            {
                break;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("enabled entry must recover after runtime/network restoration");
    consumer.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
}

#[tokio::test]
async fn multi_port_sharing_keeps_working_entries_and_follows_a_changed_target() {
    use locall_core::node::PairingScope;

    async fn target(
        reply: u8,
        address: &str,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(address).await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    while socket.read_u8().await.is_ok() {
                        if socket.write_u8(reply).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (address, task)
    }

    async fn request(client: &mut TcpStream) -> u8 {
        client.write_u8(42).await.unwrap();
        timeout(Duration::from_secs(5), client.read_u8())
            .await
            .unwrap()
            .unwrap()
    }

    async fn update_targets(
        provider: &Node,
        id: &str,
        endpoints: &[EndpointInput],
    ) -> locall_core::Service {
        provider
            .update_service(
                id,
                UpdateService {
                    rule: Some(ServiceRule::Service {
                        adapter: None,
                        endpoints: endpoints.to_vec(),
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    }

    let directories = tempfile::tempdir().unwrap();
    let provider = node(&directories.path().join("provider"), "提供设备").await;
    let consumer = node(&directories.path().join("consumer"), "访问设备").await;
    // Both nodes run on one host. This listener deliberately occupies the
    // second entry's default IPv4 port on the receiving node.
    let (api, api_task) = target(2, "127.0.0.1:0").await;
    // The first entry needs a free IPv4 port, even though its target uses IPv6.
    let (web, old_task) = target(1, &format!("[::1]:{}", free_port())).await;
    let mut endpoints = vec![
        EndpointInput {
            protocol: locall_core::Protocol::Tcp,
            id: None,
            name: Some("Web".into()),
            target: web.to_string(),
            web_url: None,
        },
        EndpointInput {
            protocol: locall_core::Protocol::Tcp,
            id: None,
            name: Some("API".into()),
            target: api.to_string(),
            web_url: None,
        },
    ];
    let service = provider
        .create_service(CreateService {
            name: "开发环境".into(),
            rule: ServiceRule::Service {
                adapter: None,
                endpoints: endpoints.clone(),
            },
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
        })
        .await
        .unwrap();
    let invitation = provider.create_invitation().await.unwrap();
    let session = consumer.begin_pairing(&invitation.text).await.unwrap();
    let invited = provider
        .pairings(PairingScope::Invitation(invitation.id))
        .await
        .unwrap();
    assert_eq!(invited[0].id, session.id);
    confirm_both(&provider, &consumer, &session.id).await;
    share(&provider, &service, &consumer.device_id()).await;
    let connect = |ports| UseService {
        peer_id: provider.device_id(),
        service_id: service.id.clone(),
        endpoint_id: None,
        ports,
    };
    let first = consumer.use_shared_service(connect(vec![])).await.unwrap();
    assert_eq!(first.conflicts.len(), 1);
    assert_eq!(first.conflicts[0].endpoint_id, service.endpoints[1].id);
    assert_eq!(first.entries.len(), 1);
    let web_entry = &first.entries[0];
    let mut existing = TcpStream::connect(&web_entry.listen_addr).await.unwrap();
    assert_eq!(request(&mut existing).await, 1);
    let old = EntryPort {
        endpoint_id: service.endpoints[1].id.clone(),
        port: free_port(),
    };
    // Replacing just the conflicting target preserves the service grant.
    endpoints[0].id = Some(service.endpoints[0].id.clone());
    endpoints[1].name = Some("API v2".into());
    let updated = update_targets(&provider, &service.id, &endpoints).await;
    assert_eq!(updated.target_generation, service.target_generation);
    // The old editor must not silently delete the new endpoint, even though
    // both versions of the service use the same grant.
    let stale = provider
        .update_service(
            &service.id,
            UpdateService {
                expected_rule_revision: Some(service.rule_revision),
                rule: Some(ServiceRule::Service {
                    adapter: None,
                    endpoints: vec![endpoints[0].clone()],
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code, "SERVICE_RULE_CHANGED");
    let service = updated;
    let api_id = &service.endpoints[1].id;
    assert_ne!(api_id, &old.endpoint_id);
    let mut selection = UseService {
        peer_id: provider.device_id(),
        service_id: service.id.clone(),
        endpoint_id: Some(api_id.clone()),
        ports: vec![old.clone()],
    };
    let Err(error) = consumer.use_shared_service(selection.clone()).await else {
        panic!("a replacement port belongs only to its selected endpoint");
    };
    assert_eq!(error.code, "INVALID_ARGUMENT");
    selection.endpoint_id = None;
    selection.ports.push(EntryPort {
        endpoint_id: web_entry.endpoint_id.clone(),
        port: free_port(),
    });
    let Err(error) = consumer.use_shared_service(selection).await else {
        panic!("a stale replacement must reject the entire selection");
    };
    assert_eq!(error.code, "ENDPOINT_CHANGED");
    assert_eq!(request(&mut existing).await, 1);
    let retry = consumer.use_shared_service(connect(vec![])).await.unwrap();
    assert_eq!(retry.conflicts.len(), 1);
    assert_eq!(&retry.conflicts[0].endpoint_id, api_id);
    assert_eq!(retry.entries.len(), 1);
    assert_eq!(retry.entries[0].listen_addr, web_entry.listen_addr);
    let ports = vec![EntryPort {
        endpoint_id: api_id.clone(),
        port: free_port(),
    }];
    let done = consumer.use_shared_service(connect(ports)).await.unwrap();
    assert!(done.conflicts.is_empty());
    let entries = consumer.entries().await.unwrap();
    assert_eq!(entries.len(), 2);
    let added = entries
        .iter()
        .find(|entry| entry.endpoint_id == service.endpoints[1].id)
        .unwrap();
    let mut api_client = TcpStream::connect(&added.listen_addr).await.unwrap();
    assert_eq!(request(&mut api_client).await, 2);

    let (new_web, new_task) = target(3, "[::1]:0").await;
    for (input, saved) in endpoints.iter_mut().zip(&service.endpoints) {
        input.id = Some(saved.id.clone());
    }
    endpoints[0].target = new_web.to_string();
    update_targets(&provider, &service.id, &endpoints).await;
    let mut new_connection = TcpStream::connect(&web_entry.listen_addr).await.unwrap();
    assert_eq!(request(&mut new_connection).await, 3);
    assert_eq!(request(&mut existing).await, 1);
    assert!(provider.grants(&service.id).await.unwrap()[0].enabled);

    endpoints.pop();
    update_targets(&provider, &service.id, &endpoints).await;
    assert!(
        timeout(Duration::from_secs(5), api_client.read_u8())
            .await
            .unwrap()
            .is_err()
    );
    consumer.remote_directory(None, true).await.unwrap();
    let entries = consumer.entries().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].listen_addr, web_entry.listen_addr);

    consumer.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
    old_task.abort();
    new_task.abort();
    api_task.abort();
}

#[tokio::test]
async fn service_switches_release_ports_without_losing_individual_pauses_or_grants() {
    use locall_core::{Protocol, UpdateEntry};
    use tokio::net::UdpSocket;

    let dirs = tempfile::tempdir().unwrap();
    let provider = node(&dirs.path().join("provider"), "Studio").await;
    let client = node(&dirs.path().join("client"), "Laptop").await;
    let (target, echo) = echo_target().await;
    let service = provider
        .create_service(CreateService {
            name: "Duplex".into(),
            rule: ServiceRule::Service {
                adapter: None,
                endpoints: [Protocol::Tcp, Protocol::Udp]
                    .into_iter()
                    .map(|protocol| EndpointInput {
                        protocol,
                        id: None,
                        name: None,
                        target: target.to_string(),
                        web_url: None,
                    })
                    .collect(),
            },
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
        })
        .await
        .unwrap();
    // The provider leaves UDP free for the target app, even after publishing.
    let link = provider
        .create_share_link(CreateShareLink {
            service_id: service.id.clone(),
            target_generation: service.target_generation,
            max_devices: 1,
            duration: ShareDuration::Day,
            lan: false,
        })
        .await
        .unwrap();
    let provider_port = UdpSocket::bind(target).await.unwrap();
    let port = free_port();
    let ports = service
        .endpoints
        .iter()
        .map(|ep| EntryPort {
            endpoint_id: ep.id.clone(),
            port,
        })
        .collect();
    let used = client.claim_share_link(&link.text, ports).await.unwrap();
    let [tcp, udp] = used.entries.as_slice() else {
        panic!("both ports should be available")
    };
    let address = &tcp.listen_addr;
    assert_eq!(address, &udp.listen_addr);
    drop(provider_port);
    assert!(UdpSocket::bind(address).await.is_err());
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_u8(42).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(5), stream.read_u8())
            .await
            .unwrap()
            .unwrap(),
        42
    );

    let serving = |enabled| UpdateService {
        enabled: Some(enabled),
        ..Default::default()
    };
    let using = |enabled| UpdateEntry {
        service_enabled: Some(enabled),
        ..Default::default()
    };
    provider
        .update_service(&service.id, serving(false))
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_secs(5), stream.read_u8())
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(
        provider
            .prepare_open(&client.device_id(), &service.id, &tcp.endpoint_id)
            .await
            .err()
            .unwrap()
            .code,
        "PROVIDER_DISABLED"
    );
    timeout(Duration::from_secs(8), async {
        while client
            .entries()
            .await
            .unwrap()
            .iter()
            .any(|e| e.provider_enabled)
        {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert!(TcpListener::bind(address).await.is_ok());
    assert!(UdpSocket::bind(address).await.is_ok());
    client.update_entry(&tcp.id, using(false)).await.unwrap();
    provider
        .update_service(&service.id, serving(true))
        .await
        .unwrap();
    client.remote_directory(None, true).await.unwrap();
    client.stop_runtime().await.unwrap();
    client.start_runtime().await.unwrap();
    assert!(
        client
            .entries()
            .await
            .unwrap()
            .iter()
            .all(|e| e.provider_enabled && !e.service_enabled && e.status == EntryStatus::Stopped)
    );

    let occupied = UdpSocket::bind(address).await.unwrap();
    let blocked = client.update_entry(&udp.id, using(true)).await.unwrap();
    assert_eq!(blocked.last_error.unwrap().code, "PORT_IN_USE");
    assert!(TcpListener::bind(address).await.is_err());
    client
        .update_entry(
            &tcp.id,
            UpdateEntry {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    client.update_entry(&udp.id, using(false)).await.unwrap();
    drop(occupied);
    assert!(UdpSocket::bind(address).await.is_ok());
    let restored = client.update_entry(&tcp.id, using(true)).await.unwrap();
    assert!(!restored.enabled);
    assert!(TcpListener::bind(address).await.is_ok());
    assert!(UdpSocket::bind(address).await.is_err());
    assert!(provider.share_links(None).await.unwrap()[0].claims[0].active);
    client.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
    echo.abort();
}

// Both nodes share a host. An application must acquire the entire port group
// on one loopback alias, including ports not yet listening on the provider.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn application_group_routes_two_udp_sources_and_withdraws_on_revoke() {
    use locall_core::{AdapterBinding, PathAction, Protocol, UpdateEntry};
    use tokio::net::UdpSocket;
    let directories = tempfile::tempdir().unwrap();
    let provider = node(&directories.path().join("server"), "提供方").await;
    let client = node(&directories.path().join("client"), "访问方").await;
    let invite = provider.create_invitation().await.unwrap();
    let pairing = client.begin_pairing(&invite.text).await.unwrap();
    confirm_both(&provider, &client, &pairing.id).await;
    let (tcp, echo) = echo_target().await;
    let port = tcp.port();
    let package = provider
        .install_adapter(
            serde_json::from_value(serde_json::json!({
                "id":"duplex", "api":1, "name":"回声", "version":"1", "base_port":port,
                "channels": [
                    {"key":"command", "name":"控制", "protocol":"tcp"},
                    {"key":"video", "name":"媒体", "protocol":"udp","priority":"media"}
                ]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let service = provider
        .create_service(CreateService {
            name: "回声".into(),
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
            rule: ServiceRule::Service {
                endpoints: vec![],
                adapter: Some(AdapterBinding {
                    digest: package.digest,
                    base_port: port,
                }),
            },
        })
        .await
        .unwrap();
    share(&provider, &service, &client.device_id()).await;
    let request = || UseService {
        peer_id: provider.device_id(),
        service_id: service.id.clone(),
        endpoint_id: None,
        ports: vec![],
    };
    let conflict = UdpSocket::bind(("0.0.0.0", port)).await.unwrap();
    assert_eq!(
        client
            .use_shared_service(request())
            .await
            .err()
            .unwrap()
            .code,
        "GROUP_CONFLICT"
    );
    assert!(client.entries().await.unwrap().is_empty());
    drop(conflict);
    let group = client.use_shared_service(request()).await.unwrap().entries;
    assert_eq!(group.len(), 2);
    assert_eq!(group[0].protocol, Protocol::Tcp);
    assert_eq!(group[1].protocol, Protocol::Udp);
    assert_eq!(group[0].listen_addr, group[1].listen_addr);
    let local = &group[0].listen_addr;
    let mut command = TcpStream::connect(local).await.unwrap();
    command.write_u8(17).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(6), command.read_u8())
            .await
            .unwrap()
            .unwrap(),
        17
    );

    let target = UdpSocket::bind(tcp).await.unwrap();
    let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut data = vec![0; 65507];
    let mut addresses = vec![];
    // Exercise segmentation without exceeding WSL mirrored localhost delivery.
    for (source, payload) in [(&a, vec![1; 1472]), (&b, vec![2; 1392])] {
        source.send_to(&payload, local).await.unwrap();
        let (len, addr) = timeout(Duration::from_secs(5), target.recv_from(&mut data))
            .await
            .expect("UDP first packet")
            .unwrap();
        assert_eq!(&data[..len], payload);
        addresses.push(addr);
    }
    assert_ne!(addresses[0], addresses[1]);
    for (source, addr, byte) in [(&b, addresses[1], 3), (&a, addresses[0], 4)] {
        let payload = vec![byte; 1472];
        target.send_to(&payload, addr).await.unwrap();
        let len = timeout(Duration::from_secs(4), source.recv(&mut data))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&data[..len], payload);
    }
    let view = client.snapshot().await.unwrap();
    let conn = view
        .service_connection(
            ServiceDirection::Outgoing,
            &provider.device_id(),
            &service.id,
        )
        .unwrap();
    assert_eq!(conn.path, Some(ConnectionPath::Direct));
    assert_eq!(conn.active_flows, 3);
    let stats = conn.datagrams.as_ref().unwrap();
    if stats.payload_limit < 1472 {
        assert!(stats.fragmented_packets >= 3);
    }
    assert_eq!((stats.sent_packets, stats.received_packets), (2, 2));

    // Offer TCP on demand, then keep both directions of an existing datagram flow.
    let incoming = provider.service_paths().await.unwrap().remove(0);
    assert_eq!(incoming.peer_name.as_deref(), Some("访问方"));
    assert_eq!(incoming.service_name, Some(service.name.clone()));
    let session = incoming.routing.session;
    let check = provider
        .path_action(&session, PathAction::TryTcp)
        .await
        .unwrap();
    let path_id = check.probes[0].path_id.clone();
    assert_ne!(check.selected.as_ref(), Some(&path_id));
    provider
        .path_action(&session, PathAction::Select { path_id })
        .await
        .unwrap();
    let routes = client.service_paths().await.unwrap().remove(0);
    assert_eq!(routes.peer_name.as_deref(), Some("提供方"));
    assert_eq!(routes.service_name.as_ref(), Some(&service.name));
    assert!(
        routes
            .open_paths
            .iter()
            .any(|p| p.route.path == ConnectionPath::Tcp && p.selected)
    );
    a.send_to(b"switched", local).await.unwrap();
    let (len, addr) = timeout(Duration::from_secs(5), target.recv_from(&mut data))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((&data[..len], addr), (&b"switched"[..], addresses[0]));
    target.send_to(b"ack", addr).await.unwrap();
    let len = timeout(Duration::from_secs(5), a.recv(&mut data))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&data[..len], b"ack");

    let switch = |enabled| UpdateEntry {
        service_enabled: Some(enabled),
        ..Default::default()
    };
    client
        .update_entry(&group[1].id, switch(false))
        .await
        .unwrap();
    assert!(TcpListener::bind(local).await.is_ok());
    let occupied = UdpSocket::bind(local).await.unwrap();
    client.stop_runtime().await.unwrap();
    client.start_runtime().await.unwrap();
    client
        .update_entry(&group[0].id, switch(true))
        .await
        .unwrap();
    timeout(Duration::from_secs(6), async {
        loop {
            if client.entries().await.unwrap().iter().all(|e| {
                e.last_error
                    .as_ref()
                    .is_some_and(|err| err.code == "GROUP_CONFLICT")
            }) {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(TcpStream::connect(local).await.is_err());
    drop(occupied);
    let toggle = |enabled| UpdateEntry {
        enabled: Some(enabled),
        ..Default::default()
    };
    let recovered = client
        .update_entry(&group[1].id, toggle(true))
        .await
        .unwrap();
    assert_eq!(recovered.id, group[1].id);
    assert_eq!(recovered.listen_addr, *local);
    provider
        .update_service(
            &service.id,
            UpdateService {
                link_mode: Some(LinkMode::Tcp),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    a.send_to(b"tcp", local).await.unwrap();
    let (len, addr) = timeout(Duration::from_secs(12), target.recv_from(&mut data))
        .await
        .expect("UDP over TCP path")
        .unwrap();
    assert_eq!(&data[..len], b"tcp");
    target.send_to(b"ok", addr).await.unwrap();
    let len = timeout(Duration::from_secs(5), a.recv(&mut data))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&data[..len], b"ok");
    assert_eq!(
        client.snapshot().await.unwrap().service_connections[0].path,
        Some(ConnectionPath::Tcp)
    );
    // A new base port moves the group without asking the consumer to subscribe again.
    let moved = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let base_port = moved.local_addr().unwrap().port();
    let edit = UpdateService {
        rule: Some(ServiceRule::Service {
            adapter: Some(AdapterBinding {
                base_port,
                ..service.adapter.unwrap()
            }),
            endpoints: vec![],
        }),
        expected_revocations: Some(Default::default()),
        ..Default::default()
    };
    let updated = provider.update_service(&service.id, edit).await.unwrap();
    assert_eq!(updated.target_generation, service.target_generation);
    let mut destination = local.parse::<SocketAddr>().unwrap();
    destination.set_port(base_port);
    timeout(Duration::from_secs(6), async {
        loop {
            let entries = client.entries().await.unwrap();
            if entries.len() == 2
                && entries.iter().all(|entry| {
                    entry.status == EntryStatus::Listening
                        && entry.listen_addr == destination.to_string()
                        && group.iter().any(|old| old.id == entry.id)
                })
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the subscribed group did not follow the new base port");
    a.send_to(b"moved", destination).await.unwrap();
    let len = timeout(Duration::from_secs(5), moved.recv(&mut data))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&data[..len], b"moved");
    provider
        .set_grant(&service.id, &client.device_id(), None)
        .await
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while !client.entries().await.unwrap().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("entry group was not withdrawn");
    assert_eq!(provider.snapshot().await.unwrap().active_flows, 0);

    // The provider replaces the paused app while this device is offline.
    share(&provider, &updated, &client.device_id()).await;
    let paused = client.use_shared_service(request()).await.unwrap().entries;
    let id = &paused[0].id;
    client.update_entry(id, toggle(false)).await.unwrap();
    client.stop_runtime().await.unwrap();
    let replacement = provider
        .update_service(
            &updated.id,
            UpdateService {
                rule: Some(port_rule(tcp.to_string(), None)),
                expected_revocations: Some([client.device_id()].into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    share(&provider, &replacement, &client.device_id()).await;
    client
        .set_device_addresses(
            &provider.device_id(),
            decode_invitation(&invite.text)
                .unwrap()
                .endpoint
                .ip_addrs()
                .map(ToString::to_string)
                .collect(),
        )
        .await
        .unwrap();
    client.start_runtime().await.unwrap();
    let error = client.update_entry(id, toggle(true)).await.unwrap_err();
    assert_eq!(error.code, "ENDPOINT_CHANGED");
    assert!(client.entries().await.unwrap().is_empty());
    client.stop_runtime().await.unwrap();
    provider.stop_runtime().await.unwrap();
    echo.abort();
}

#[cfg(all(target_os = "linux", not(feature = "restricted-adapters")))]
#[tokio::test]
async fn scripted_udp_confirms_the_exact_revision_and_delivers_the_first_packet_once() {
    use locall_core::AdapterBinding;
    use tokio::net::UdpSocket;
    let directories = tempfile::tempdir().unwrap();
    let server = node(&directories.path().join("server"), "提供方").await;
    let client = node(&directories.path().join("client"), "访问方").await;
    let invitation = server.create_invitation().await.unwrap();
    let pairing = client.begin_pairing(&invitation.text).await.unwrap();
    confirm_both(&server, &client, &pairing.id).await;
    let target = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = target.local_addr().unwrap().port();
    // A client script may span multiple control frames. Only its digest travels in the directory.
    let source = format!("/*{}*/export default b => b[0] === 47", "适配".repeat(4096));
    let mut package: locall_core::AdapterPackage = serde_json::from_value(serde_json::json!({
        "api":1,"id":"osc", "version":"1","name":"合成器","base_port":port,
        "channels":[{"key":"osc","name":"OSC","protocol":"udp","reliable":true}],
        "provider_script":"export default (b, c) => c === 'osc' && b[1] === 115",
        "client_script":source,
    }))
    .unwrap();
    let rule = |digest| ServiceRule::Service {
        adapter: Some(AdapterBinding {
            digest,
            base_port: port,
        }),
        endpoints: vec![],
    };
    let installed = server.install_adapter(package.clone()).await.unwrap();
    let service = server
        .create_service(CreateService {
            name: "合成器".into(),
            link_mode: LinkMode::Auto,
            parallel: Default::default(),
            rule: rule(installed.digest.clone()),
        })
        .await
        .unwrap();
    share(&server, &service, &client.device_id()).await;
    let use_group = || {
        client.use_shared_service(UseService {
            peer_id: server.device_id(),
            service_id: service.id.clone(),
            endpoint_id: None,
            ports: vec![],
        })
    };
    assert_eq!(
        use_group().await.err().unwrap().code,
        "ADAPTER_APPROVAL_REQUIRED"
    );
    let (digest, script) = client
        .client_script(&server.device_id(), &service.id)
        .await
        .unwrap();
    assert_eq!((&digest, &script), (&installed.digest, &source));
    let approve = |revision| {
        client.approve_client_script(
            server.device_id(),
            service.id.clone(),
            revision,
            source.clone(),
        )
    };
    approve(digest.clone()).await.unwrap();
    let group = use_group().await.unwrap();
    let address = &group.entries[0].listen_addr;
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    sender.connect(address).await.unwrap();
    sender.send(b"/no").await.unwrap();
    timeout(Duration::from_secs(4), async {
        while !client.entries().await.unwrap()[0]
            .last_error
            .as_ref()
            .is_some_and(|e| e.code == "ADAPTER_REJECTED")
        {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("provider rejected first packet");
    sender.send(b"/status").await.unwrap();
    sender.send(b"data").await.unwrap();
    let mut buffer = [0; 32];
    for expected in [b"/status".as_slice(), b"data"] {
        let (size, from) = timeout(Duration::from_secs(4), target.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..size], expected);
        target.send_to(expected, from).await.unwrap();
        let size = timeout(Duration::from_secs(4), sender.recv(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..size], expected);
    }
    let last_attempt = async |side: &Node| {
        let connection = side.snapshot().await.unwrap().service_connections.remove(0);
        connection.last_attempt.unwrap()
    };
    let accepted = last_attempt(&server).await;
    assert!(accepted.error.is_none());
    assert!(last_attempt(&client).await.error.is_none());

    // A new source rejected by the client script never reaches the provider.
    let rejected = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    rejected.send_to(b"invalid", address).await.unwrap();
    timeout(Duration::from_secs(4), async {
        loop {
            let attempt = last_attempt(&client).await;
            if let Some(error) = attempt.error {
                assert_eq!(attempt.endpoint_id, group.entries[0].endpoint_id);
                assert_eq!(error.code, "ADAPTER_REJECTED");
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(last_attempt(&server).await.at, accepted.at);

    // Same version and same client code, but changed provider policy.
    package.provider_script = None;
    let next = server.install_adapter(package).await.unwrap();
    server
        .update_service(
            &service.id,
            UpdateService {
                rule: Some(rule(next.digest.clone())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        use_group().await.err().unwrap().code,
        "ADAPTER_APPROVAL_REQUIRED"
    );
    assert_eq!(
        approve(digest).await.unwrap_err().code,
        "SERVICE_RULE_CHANGED"
    );
    approve(next.digest).await.unwrap();
    assert_eq!(&use_group().await.unwrap().entries[0].listen_addr, address);
    client.stop_runtime().await.unwrap();
    server.stop_runtime().await.unwrap();
}
