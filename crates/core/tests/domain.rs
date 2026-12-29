use locall_core::{node::decode_invitation, *};
use std::{future::pending, time::Duration};
use tokio::sync::oneshot;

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

async fn node() -> (tempfile::TempDir, Node) {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    (directory, node)
}

async fn issue_invitation(node: &Node) -> InvitationPayload {
    node.update_settings(UpdateSettings {
        infrastructure_mode: Some("private".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    node.start_runtime().await.unwrap();
    let invitation = node.create_invitation().await.unwrap();
    node.stop_runtime().await.unwrap();
    decode_invitation(&invitation.text).unwrap()
}

async fn pair(a: &Node, b: &Node) -> String {
    let payload = issue_invitation(a).await;
    let session = a
        .claim_invitation(&b.device_id(), &payload.id, &payload.token)
        .await
        .unwrap();
    let imported = b.import_pairing(&payload, &session).await.unwrap();
    assert_eq!(session.code, imported.code);
    assert!(a.devices().await.unwrap().is_empty());
    let a_confirmed = a.confirm_pairing(&session.id).await.unwrap();
    assert!(a.devices().await.unwrap().is_empty());
    let b_confirmed = b.confirm_pairing(&session.id).await.unwrap();
    a.receive_pairing_status(
        &b.device_id(),
        &session.id,
        b_confirmed.local_confirmed,
        false,
    )
    .await
    .unwrap();
    b.receive_pairing_status(
        &a.device_id(),
        &session.id,
        a_confirmed.local_confirmed,
        false,
    )
    .await
    .unwrap();
    a.receive_pairing_status(&b.device_id(), &session.id, true, true)
        .await
        .unwrap();
    b.receive_pairing_status(&a.device_id(), &session.id, true, true)
        .await
        .unwrap();
    assert_eq!(a.devices().await.unwrap().len(), 1);
    session.id
}

#[tokio::test]
async fn late_pairing_updates_preserve_completion_and_still_check_the_sender() {
    let (_da, a) = node().await;
    let (_db, b) = node().await;
    let id = pair(&a, &b).await;
    let peer = b.device_id();

    let late = a
        .receive_pairing_status(&peer, &id, true, false)
        .await
        .unwrap();
    assert_eq!(late.state, PairingState::Completed);
    assert_eq!(
        a.confirm_pairing(&id).await.unwrap().state,
        PairingState::Completed
    );
    let other = a
        .receive_pairing_status(&a.device_id(), &id, true, true)
        .await
        .unwrap_err();
    assert_eq!(other.code, "PAIRING_ENDED");
    let invalid = a
        .receive_pairing_status(&peer, &id, false, true)
        .await
        .unwrap_err();
    assert_eq!(invalid.code, "INVALID_ARGUMENT");
    assert_eq!(a.devices().await.unwrap()[0].pairing_id, id);
}

#[tokio::test]
async fn invitation_has_one_authenticated_claimant_even_when_claims_race() {
    let (_directory, a) = node().await;
    assert_eq!(
        a.create_invitation().await.unwrap_err().code,
        "CORE_STOPPED"
    );
    let payload = issue_invitation(&a).await;
    let first = iroh::SecretKey::from_bytes(&[41; 32]).public().to_string();
    let second = iroh::SecretKey::from_bytes(&[42; 32]).public().to_string();
    let (left, right) = tokio::join!(
        a.claim_invitation(&first, &payload.id, &payload.token),
        a.claim_invitation(&second, &payload.id, &payload.token)
    );
    assert_ne!(left.is_ok(), right.is_ok());
    let (winner, loser, session) = if let Ok(session) = left {
        (first, second, session)
    } else {
        (second, first, right.unwrap())
    };
    assert_eq!(
        a.claim_invitation(&winner, &payload.id, &payload.token)
            .await
            .unwrap()
            .id,
        session.id
    );
    assert_eq!(
        a.claim_invitation(&loser, &payload.id, &payload.token)
            .await
            .unwrap_err()
            .code,
        "INVITE_USED"
    );
    assert!(a.devices().await.unwrap().is_empty());
}

struct EndSignal(Option<oneshot::Sender<()>>);
impl Drop for EndSignal {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}
fn live_flow() -> (
    impl std::future::Future<Output = Result<()>> + Send + 'static,
    oneshot::Receiver<()>,
) {
    let (tx, rx) = oneshot::channel();
    let guard = EndSignal(Some(tx));
    (
        async move {
            let _guard = guard;
            pending::<Result<()>>().await
        },
        rx,
    )
}

#[tokio::test]
async fn revoke_cancels_old_flow_and_pending_admission_without_affecting_other_service() {
    let (_da, a) = node().await;
    let (_db, b) = node().await;
    let pairing_id = pair(&a, &b).await;
    let first = a
        .create_service(CreateService {
            name: "SSH".into(),
            rule: port_rule("127.0.0.1:2222", None),
            link_mode: LinkMode::default(),
            parallel: Default::default(),
        })
        .await
        .unwrap();
    let second = a
        .create_service(CreateService {
            name: "Web".into(),
            rule: port_rule("127.0.0.1:8080", None),
            link_mode: LinkMode::Tcp,
            parallel: Parallelism::Dual,
        })
        .await
        .unwrap();
    assert!(a.grants(&first.id).await.unwrap().is_empty());
    let selected = |service: &Service| {
        Some(GrantRequest {
            pairing_id: pairing_id.clone(),
            target_generation: service.target_generation,
        })
    };
    a.set_grant(&first.id, &b.device_id(), selected(&first))
        .await
        .unwrap();
    a.set_grant(&second.id, &b.device_id(), selected(&second))
        .await
        .unwrap();
    let provided = a.provided_services().await.unwrap();
    assert_eq!(provided[0].service.endpoints, first.endpoints);
    assert_eq!(provided[1].service.endpoints, second.endpoints);
    let published = a.services_for_peer(&b.device_id()).await.unwrap();
    assert_eq!(published.len(), 2);
    for service in [&first, &second] {
        let shared = published.iter().find(|s| s.id == service.id).unwrap();
        assert_eq!(shared.endpoints[0].id, service.endpoints[0].id);
    }
    // This isolates the public authorization seam; no transport readiness is claimed.
    a.set_runtime_state(RuntimeState::Running, None)
        .await
        .unwrap();
    let pending_old = a
        .prepare_open(&b.device_id(), &first.id, &first.endpoints[0].id)
        .await
        .unwrap();
    let permit = a
        .prepare_open(&b.device_id(), &first.id, &first.endpoints[0].id)
        .await
        .unwrap();
    let (future, first_end) = live_flow();
    a.spawn_flow(permit, future).await.unwrap();
    let permit = a
        .prepare_open(&b.device_id(), &second.id, &second.endpoints[0].id)
        .await
        .unwrap();
    let (future, mut second_end) = live_flow();
    a.spawn_flow(permit, future).await.unwrap();
    a.set_grant(&first.id, &b.device_id(), None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), first_end)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        second_end.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    let error = a
        .spawn_flow(pending_old, async { Ok(()) })
        .await
        .unwrap_err();
    assert_eq!(error.code, "GRANT_STALE");
    let renamed = a
        .update_service(
            &second.id,
            UpdateService {
                name: Some("Renamed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.target_generation, 1);
    assert_eq!(renamed.link_mode, LinkMode::Tcp);
    assert_eq!(renamed.parallel, Parallelism::Dual);
    assert!(matches!(
        second_end.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    let mut edit = UpdateService {
        rule: Some(port_rule("127.0.0.1:8081", None)),
        expected_rule_revision: Some(renamed.rule_revision),
        ..Default::default()
    };
    let preview = a
        .preview_service_update(&second.id, edit.clone())
        .await
        .unwrap();
    assert!(preview.replaces_target);
    assert_eq!(preview.affected.len(), 1);
    assert_eq!(preview.affected[0].peer_id, b.device_id());
    assert_eq!(preview.service.endpoints[0].target, "127.0.0.1:8081");
    edit.expected_revocations = Some(Default::default());
    assert_eq!(
        a.update_service(&second.id, edit.clone())
            .await
            .unwrap_err()
            .code,
        "SERVICE_RULE_CHANGED"
    );
    assert!(a.grants(&second.id).await.unwrap()[0].enabled);
    edit.expected_revocations = Some(
        preview
            .affected
            .into_iter()
            .map(|user| user.peer_id)
            .collect(),
    );
    let changed = a.update_service(&second.id, edit).await.unwrap();
    assert_eq!(changed.endpoints, preview.service.endpoints);
    assert_eq!(changed.target_generation, 2);
    assert_eq!(changed.link_mode, LinkMode::Tcp);
    tokio::time::timeout(Duration::from_secs(1), second_end)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        a.set_grant(&second.id, &b.device_id(), selected(&second))
            .await
            .unwrap_err()
            .code,
        "GRANT_STALE"
    );
    let previous_pair = GrantRequest {
        pairing_id: "old".into(),
        target_generation: changed.target_generation,
    };
    assert_eq!(
        a.set_grant(&second.id, &b.device_id(), Some(previous_pair))
            .await
            .unwrap_err()
            .code,
        "GRANT_STALE"
    );
    assert!(!a.grants(&second.id).await.unwrap()[0].enabled);
    assert_eq!(
        a.prepare_open(&b.device_id(), &second.id, &second.endpoints[0].id)
            .await
            .err()
            .unwrap()
            .code,
        "GRANT_REQUIRED"
    );
}

#[tokio::test]
async fn direct_port_and_punch_edits_validate_the_combined_settings() {
    let (_dir, node) = node().await;
    let edit = |patch| node.update_settings(serde_json::from_value(patch).unwrap());
    let listen = edit(serde_json::json!({"direct_port":4600}));
    let mut expected = edit(serde_json::json!({"tcp":{
        "bind":"127.0.0.1:4700", "candidate":"127.0.0.1:4800", "disable_port_mapping":true
    }}))
    .await
    .unwrap();
    expected.direct_port = 4600;
    assert_eq!(listen.await.unwrap(), expected);
    let conflict = edit(serde_json::json!({"direct_port":4700}))
        .await
        .unwrap_err();
    assert_eq!(conflict.code, "INVALID_ARGUMENT");
    assert_eq!(node.settings().await.unwrap(), expected);
    expected.tcp.bind = None;
    expected.tcp.candidate = None;
    assert_eq!(
        edit(serde_json::json!({"tcp":{"bind":null}}))
            .await
            .unwrap(),
        expected
    );
}

#[tokio::test]
async fn identity_survives_reopen_and_missing_existing_key_never_silently_rekeys() {
    let (directory, a) = node().await;
    let identity = a.device_id();
    assert!(!a.settings().await.unwrap().node_name.trim().is_empty());
    // A saved generic name is still a user's existing setting on reopen.
    a.update_settings(UpdateSettings {
        node_name: Some("我的设备".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    drop(a);
    let reopened = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    assert_eq!(reopened.device_id(), identity);
    assert_eq!(reopened.settings().await.unwrap().node_name, "我的设备");
    drop(reopened);
    std::fs::remove_file(directory.path().join("identity.key")).unwrap();
    let error = Node::open(NodeConfig::new(directory.path()))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, "IDENTITY_UNAVAILABLE");
    assert!(!directory.path().join("identity.key").exists());
}

#[tokio::test]
async fn device_alias_is_local_and_survives_reopen_without_changing_identity() {
    let (directory, a) = node().await;
    let (_other, b) = node().await;
    pair(&a, &b).await;
    let peer = b.device_id();
    let original = a.devices().await.unwrap().remove(0);
    let aliased = a
        .set_device_alias(&peer, "  家里 NAS  ".into())
        .await
        .unwrap();
    assert_eq!(aliased.name, "家里 NAS");
    assert_eq!(aliased.reported_name, original.reported_name);
    assert_eq!(aliased.pairing_id, original.pairing_id);
    assert!(b.devices().await.unwrap()[0].alias.is_none());
    a.update_settings(UpdateSettings {
        node_name: Some("😀".repeat(64)),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(
        a.update_settings(UpdateSettings {
            node_name: Some("😀".repeat(65)),
            ..Default::default()
        })
        .await
        .is_err()
    );
    drop(a);
    let reopened = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    assert_eq!(
        reopened.devices().await.unwrap()[0].alias.as_deref(),
        Some("家里 NAS")
    );
    let restored = reopened.set_device_alias(&peer, "  ".into()).await.unwrap();
    assert_eq!(restored.name, restored.reported_name);
    assert!(restored.alias.is_none());
}

#[tokio::test]
async fn runtime_preferences_survive_reopen_and_mechanical_stop_preserves_intent() {
    let (directory, node) = node().await;
    let legacy: Settings = serde_json::from_value(serde_json::json!({
        "node_name": "旧配置", "infrastructure_mode": "private", "relay_urls": [],
        "discovery_urls": [], "management_listen": "127.0.0.1:3000"
    }))
    .unwrap();
    assert!(legacy.keep_running);
    assert!(!legacy.start_on_boot);
    assert_eq!(legacy.address_probes, AddressProbes::Auto);
    assert!(legacy.proxy_url.is_empty());
    node.update_settings(UpdateSettings {
        infrastructure_mode: Some("private".into()),
        start_on_boot: Some(true),
        ..Default::default()
    })
    .await
    .unwrap();
    node.reconcile_runtime().await.unwrap();
    assert_eq!(
        node.snapshot().await.unwrap().runtime,
        RuntimeState::Running
    );
    node.stop_runtime().await.unwrap();
    assert!(node.settings().await.unwrap().keep_running);
    node.set_keep_running(false).await.unwrap();
    drop(node);
    let reopened = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    assert!(!reopened.settings().await.unwrap().keep_running);
    assert!(reopened.settings().await.unwrap().start_on_boot);
    reopened.reconcile_runtime().await.unwrap();
    assert_eq!(
        reopened.snapshot().await.unwrap().runtime,
        RuntimeState::Stopped
    );
}

#[tokio::test]
async fn explicit_web_url_is_metadata_and_can_be_cleared_without_changing_the_target() {
    let (_directory, node) = node().await;
    let service = node
        .create_service(CreateService {
            name: "控制台".into(),
            rule: port_rule(
                "127.0.0.1:8080",
                Some("http://localhost:8080/app?view=home#main".into()),
            ),
            link_mode: LinkMode::default(),
            parallel: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(
        service.endpoints[0].web_url.as_deref(),
        Some("http://localhost:8080/app?view=home#main")
    );
    let renamed = node
        .update_service(
            &service.id,
            UpdateService {
                name: Some("工作台".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.endpoints[0].web_url, service.endpoints[0].web_url);
    for url in [
        "https://example.com:8080/",
        "https://user@localhost:8080/",
        "http://:password@127.0.0.1:8080/",
    ] {
        let invalid = node
            .update_service(
                &service.id,
                UpdateService {
                    rule: Some(port_rule("127.0.0.1:8080", Some(url.into()))),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(invalid.code, "INVALID_ARGUMENT");
    }
    assert!(
        node.update_service(
            &service.id,
            UpdateService {
                rule: Some(port_rule(
                    "127.0.0.1:8081",
                    service.endpoints[0].web_url.clone()
                )),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    let cleared = node
        .update_service(
            &service.id,
            UpdateService {
                rule: Some(port_rule("127.0.0.1:8080", None)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(cleared.endpoints[0].web_url.is_none());
    assert_eq!(cleared.target_generation, service.target_generation);
    assert!(
        node.services().await.unwrap()[0].endpoints[0]
            .web_url
            .is_none()
    );
}

#[tokio::test]
async fn existing_port_rules_keep_their_grants_and_saved_addresses_after_upgrade() {
    use sqlx::{
        migrate::Migrator,
        sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    };
    use std::borrow::Cow;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("locall.sqlite3");
    let pool = SqlitePoolOptions::new()
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true),
        )
        .await
        .unwrap();
    let all = sqlx::migrate!();
    Migrator {
        migrations: Cow::Owned(all.iter().take(5).cloned().collect()),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        "
      INSERT INTO services(id,name,target,target_generation,web_url)
        VALUES('provided','控制台','127.0.0.1:8080',3,'http://localhost:8080/admin');
      INSERT INTO devices(peer_id,name,pairing_id,paired_at,mutual)
        VALUES('other','NAS','pair',0,1);
      INSERT INTO grants(peer_id,service_id,pairing_id,target_generation,grant_generation,enabled)
        VALUES('other','provided','pair',3,5,1);
      INSERT INTO remote_services(peer_id,id,name,target_generation,available,port,web_url)
        VALUES('other','remote','远端服务',1,1,9000,'http://user:password@localhost:9000/');
      INSERT INTO entries(id,peer_id,service_id,listen_addr,enabled)
        VALUES('entry','other','remote','127.0.0.1:19000',0);
    ",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let upgraded = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let service = upgraded.services().await.unwrap().remove(0);
    assert_eq!(service.kind, ServiceKind::Port);
    assert_eq!(service.id, "provided");
    assert_eq!(service.endpoints[0].id, "provided");
    assert_eq!(
        service.endpoints[0].web_url.as_deref(),
        Some("http://localhost:8080/admin")
    );
    assert_eq!(
        upgraded.grants("provided").await.unwrap()[0].grant_generation,
        5
    );
    let entry = upgraded.entries().await.unwrap().remove(0);
    assert_eq!(entry.id, "entry");
    assert_eq!(entry.endpoint_id, "remote");
    assert_eq!(entry.listen_addr, "127.0.0.1:19000");
    assert!(!entry.enabled);
    let remote = upgraded.remote_services().await.unwrap();
    assert_eq!(remote[0].endpoints[0].port, 9000);
    assert!(remote[0].endpoints[0].web_url.is_none());

    let db = store::open(&path).await.unwrap();
    sqlx::query("UPDATE service_endpoints SET web_url='http://user:password@localhost:8080/'")
        .execute(&db)
        .await
        .unwrap();
    let published = upgraded.services_for_peer("other").await.unwrap();
    assert_eq!(published[0].endpoints[0].port, 8080);
    assert!(published[0].endpoints[0].web_url.is_none());

    upgraded.delete_service(&service.id).await.unwrap();
    assert!(upgraded.grants(&service.id).await.unwrap().is_empty());
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM service_endpoints")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}
