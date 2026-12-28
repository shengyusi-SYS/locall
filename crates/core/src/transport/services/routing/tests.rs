//! Exercise the wire protocol against a peer that can withhold a particular reply.
use super::*;
use crate::{
    LinkMode, NodeConfig, Parallelism, PathPreference, ServiceLink, Settings,
    protocol::SERVICE_ALPN, transport::services::links::Routing,
};
use iroh::endpoint::Connection;
use std::sync::Arc;

async fn peer(dir: &std::path::Path) -> (Node, TransportRuntime) {
    let node = Node::open(NodeConfig::new(dir)).await.unwrap();
    let settings = Settings {
        infrastructure_mode: "private".into(),
        lan_discovery: false,
        ..Default::default()
    };
    // These detached sessions have no path watcher. Only the test's second
    // socket should replace the initial path, even on a multi-homed host.
    let network = crate::network::Network::test_subnets(&["127.0.0.1/8"]);
    let infrastructure = crate::transport::infrastructure::Infrastructure::new(&settings).unwrap();
    let builder = infrastructure
        .builder()
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap();
    let runtime =
        TransportRuntime::bind_endpoint(&node, settings, network, infrastructure, builder)
            .await
            .unwrap();
    (node, runtime)
}

fn session(
    runtime: &TransportRuntime,
    connection: Connection,
    parallel: Parallelism,
) -> Arc<Session> {
    let session = Session::new(
        connection,
        runtime.transport_defaults().negotiate(0),
        ServiceLink {
            mode: LinkMode::Auto,
            parallel,
        },
        Default::default(),
        Routing::new(PathPreference::default(), true, runtime),
    );
    session.refresh_route(&runtime.infrastructure.tracker);
    session
}

async fn command(session: &Session) -> (SendStream, RecvStream, ServiceRequest) {
    let (send, mut recv) = session.connection.accept_bi().await.unwrap();
    let (request, _) = protocol::read_message::<_, Envelope<ServiceRequest>>(&mut recv)
        .await
        .unwrap();
    (send, recv, request.message)
}

async fn connect(
    provider: &TransportRuntime,
    consumer: &TransportRuntime,
    parallel: Parallelism,
) -> (Arc<Session>, Arc<Session>) {
    let (server, client) = tokio::join!(
        async { provider.endpoint.accept().await.unwrap().await.unwrap() },
        consumer
            .endpoint
            .connect(provider.lan_endpoint().unwrap(), SERVICE_ALPN)
    );
    (
        session(provider, server, Parallelism::Single),
        session(consumer, client.unwrap(), parallel),
    )
}

#[tokio::test]
async fn opening_flow_survives_a_path_change_before_the_first_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, provider) = peer(&dir.path().join("provider")).await;
    let (guest, consumer) = peer(&dir.path().join("consumer")).await;
    let (server, client) = connect(&provider, &consumer, Parallelism::Single).await;
    let primary = client.path.borrow().clone().unwrap();
    let observed = client.path.subscribe();
    let trial = consumer.new_udp_port(&client).await.unwrap();
    client.refresh_route(&consumer.infrastructure.tracker);
    assert!(
        !observed.has_changed().unwrap(),
        "adding a backup announced a route change"
    );
    let (retiring, _) = client.eligible(&trial).unwrap();
    let tracker = &consumer.infrastructure.tracker;
    client
        .apply_selected(
            PathPreference {
                temporary: Some(trial),
                ..client.routing.preference()
            },
            tracker,
            None,
        )
        .unwrap();

    let (resume, retired) = oneshot::channel();
    let lease = client.lease();
    let open = lease.admit(
        "web",
        client.connection.open_bi(),
        async |mut send, mut recv| {
            send_control(
                &guest,
                &mut send,
                ServiceRequest::Open {
                    endpoint_id: "web".into(),
                },
            )
            .await?;
            retired.await.unwrap();
            send.write_all(b"a").await.unwrap();
            let (response, _) = client.read_reply(&guest, &mut recv).await?;
            assert!(matches!(response, Response::Ready));
            Ok(send)
        },
    );
    let reply = async {
        let (mut send, mut recv, request) = command(&server).await;
        assert!(matches!(request, ServiceRequest::Open { .. }));
        {
            let usage = client.usage.lock().unwrap();
            assert_eq!(usage.active_flows, 0);
            assert_eq!(usage.fast_paths.as_deref(), Some([retiring].as_slice()));
        }
        client.routing.state.send_modify(|s| s.trials.clear());
        client
            .connection
            .paths_stream()
            .wait_closed(retiring)
            .await
            .unwrap();
        client.refresh_route(tracker);
        resume.send(()).unwrap();
        let mut byte = [0];
        recv.read_exact(&mut byte).await.unwrap();
        assert_eq!(&byte, b"a");
        send.set_affinity(primary.primary()).unwrap();
        send_control(&owner, &mut send, Response::Ready)
            .await
            .unwrap();
        recv
    };
    timeout(CONNECT_WAIT, async {
        let (opened, mut reader) = tokio::join!(open, reply);
        let (_flow, mut writer) = opened.unwrap();
        writer.write_all(b"b").await.unwrap();
        let mut byte = [0];
        reader.read_exact(&mut byte).await.unwrap();
        assert_eq!(&byte, b"b");
    })
    .await
    .unwrap();
    {
        let usage = client.usage.lock().unwrap();
        assert_eq!(usage.business_flows, 0);
        assert!(usage.fast_paths.is_none());
    }
    tokio::join!(provider.endpoint.close(), consumer.endpoint.close());
}

#[tokio::test]
async fn refused_extra_ports_share_a_retry_and_preserve_the_primary_stream() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, provider) = peer(&dir.path().join("provider")).await;
    let (guest, consumer) = peer(&dir.path().join("consumer")).await;
    let (server, client) = connect(&provider, &consumer, Parallelism::Quad).await;
    let primary = client.path.borrow().clone().unwrap();
    let (mut writer, _) = client.connection.open_bi().await.unwrap();
    writer.set_affinity(primary.primary()).unwrap();
    writer.write_all(b"a").await.unwrap();
    let (_, mut reader) = server.connection.accept_bi().await.unwrap();
    let mut state = client.routing.state.subscribe();
    consumer.maintain_ports(&guest, &client);
    timeout(CONNECT_WAIT, async {
        let (send, recv, request) = command(&server).await;
        assert!(matches!(request, ServiceRequest::JoinPath { .. }));
        // The provider accepts only the original port.
        provider
            .serve_routing(&owner, &server, Some("echo"), (send, recv), request)
            .await;
        let _ = state.wait_for(|s| s.port_retry.is_some()).await.unwrap();
        let routing = client.routes().routing;
        assert!(routing.port_retry_in_ms.is_some());
        assert_eq!(routing.ports.len(), 1);
        assert_eq!(routing.ports[0].id, primary.id.to_string());
        writer.write_all(b"b").await.unwrap();
        let mut bytes = [0; 2];
        reader.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"ab");
    })
    .await
    .unwrap();
    tokio::join!(provider.endpoint.close(), consumer.endpoint.close());
}

#[tokio::test]
async fn lost_path_reply_restores_in_place_and_fences_late_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, provider) = peer(&dir.path().join("provider")).await;
    let (guest, consumer) = peer(&dir.path().join("consumer")).await;
    let (server, client) = connect(&provider, &consumer, Parallelism::Single).await;
    let initial = server.routing.preference();
    let selected = |s: &Session| s.path.borrow().as_ref().unwrap().id.to_string();
    let original = selected(&server);
    let trial = consumer.new_udp_port(&client).await.unwrap();
    server.wait_for_client_path(&trial).await;
    assert_ne!(trial, original);
    let proposal = PathPreference {
        temporary: Some(trial.clone()),
        ..initial.clone()
    };
    let (mut writer, _) = server.connection.open_bi().await.unwrap();
    writer.write_all(b"a").await.unwrap();
    let (_other, mut reader) = client.connection.accept_bi().await.unwrap();

    let old = server
        .send_command(&owner, server.path_update(proposal.clone()))
        .await
        .unwrap();
    let (send, recv, late) = command(&client).await;
    let accept = || async {
        let (send, recv, request) = command(&client).await;
        consumer
            .serve_routing(&guest, &client, None, (send, recv), request)
            .await;
    };
    let change = || {
        provider.change_path(
            &owner,
            &server,
            "ssh",
            PathChoice::Select(trial.clone()),
            None,
        )
    };
    let (result, ()) = tokio::join!(change(), async {
        let (mut reply, request, ServiceRequest::ApplyPath(update)) = command(&client).await else {
            panic!()
        };
        consumer
            .accept_selection(&client, update.into_preference(), request.id().index())
            .await
            .unwrap();
        assert_eq!(client.routing.preference(), proposal);
        assert_eq!(selected(&client), trial);
        reply.reset(0u32.into()).unwrap();
        accept().await;
    });
    assert!(result.is_err());
    consumer
        .serve_routing(&guest, &client, None, (send, recv), late)
        .await;
    assert!(matches!(
        old.read().await.unwrap().message,
        Response::Error(_)
    ));
    assert_eq!(server.routing.preference(), initial);
    assert_eq!(client.routing.preference(), initial);
    assert_eq!(selected(&server), original);
    assert_eq!(selected(&client), original);

    // These detached endpoints have no running node to persist a pin.
    let pin = provider.change_path(&owner, &server, "ssh", PathChoice::Pin(trial.clone()), None);
    let (result, ()) = tokio::join!(pin, async {
        accept().await;
        assert_eq!(selected(&client), trial);
        accept().await;
    });
    assert_eq!(result.unwrap_err().code, "CORE_STOPPED");
    assert_eq!(selected(&server), original);
    assert_eq!(selected(&client), original);

    // An explicit refusal must not trigger a second request or close the service.
    let (result, ()) = tokio::join!(change(), async {
        let (mut send, _, _) = command(&client).await;
        crate::transport::send_control(&guest, &mut send, Response::Error(excluded()))
            .await
            .unwrap();
        send.finish().unwrap();
    });
    assert_eq!(result.unwrap_err().code, "PATH_EXCLUDED");
    writer.write_all(b"b").await.unwrap();
    let mut bytes = [0; 2];
    reader.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"ab");

    // Only an unconfirmed recovery retires this connection.
    let (result, ()) = tokio::join!(change(), async {
        for expected in [&proposal, &initial] {
            let (mut reply, _, ServiceRequest::ApplyPath(update)) = command(&client).await else {
                panic!()
            };
            assert_eq!(&update.into_preference(), expected);
            reply.reset(0u32.into()).unwrap();
        }
    });
    assert_eq!(result.unwrap_err().code, "PATH_SESSION_GONE");
    assert!(server.connection.close_reason().is_some());
    tokio::join!(provider.endpoint.close(), consumer.endpoint.close());
}
