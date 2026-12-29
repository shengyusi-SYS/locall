use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use locall_core::{Node, NodeConfig, store};
use locall_manage::{ManageConfig, Management, auth::Backend};
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone)]
struct Session {
    cookie: String,
    proof: String,
}

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    session: Option<&Session>,
    body: Option<Value>,
) -> axum::response::Response {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("x-locall-request", "1");
    if let Some(session) = session {
        request = request.header(header::COOKIE, &session.cookie);
        if !session.proof.is_empty() {
            request = request.header(locall_manage::SESSION_HEADER, &session.proof);
        }
    }
    let body = if let Some(body) = body {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&body).unwrap())
    } else {
        Body::empty()
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

fn credentials(response: &axum::response::Response) -> Session {
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let proof = response.headers()[locall_manage::SESSION_HEADER]
        .to_str()
        .unwrap()
        .to_owned();
    Session { cookie, proof }
}

async fn json_body(response: axum::response::Response) -> Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test]
async fn persistent_sessions_and_password_recovery_preserve_node_identity() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let identity = node.device_id();
    let management = Management::new(node.clone(), ManageConfig::default())
        .await
        .unwrap();
    let app = management.router();

    let response = request(&app, "GET", "/services", None, None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(json_body(response).await["code"], "AUTH_REQUIRED");
    let setup = json_body(request(&app, "GET", "/setup", None, None).await).await;
    assert_eq!(setup, json!({"initialized": false}));

    let setup_token = management.setup_token().await.unwrap();
    let before = node.settings().await.unwrap();
    let invalid = request(
        &app,
        "POST",
        "/setup",
        None,
        Some(json!({
            "setup_token": setup_token, "node_name": "unsaved", "password": "密码短"
        })),
    )
    .await;
    assert_eq!(json_body(invalid).await["code"], "INVALID_ARGUMENT");
    assert_eq!(node.settings().await.unwrap(), before);
    assert_eq!(management.setup_token().await.as_ref(), Some(&setup_token));

    let response = request(&app, "POST", "/setup", None, Some(json!({"setup_token": setup_token, "node_name": "test node", "password": "initial-password-1"}))).await;
    assert_eq!(response.status(), StatusCode::OK);
    let first_session = credentials(&response);
    assert!(management.setup_token().await.is_none());
    let response = request(&app, "POST", "/runtime/stop", Some(&first_session), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_body(response).await["runtime"], "stopped");
    assert_eq!(
        request(&app, "GET", "/services", Some(&first_session), None)
            .await
            .status(),
        StatusCode::OK
    );

    // A new HTTP service instance recovers the same session from SQLite.
    let restarted = Management::new(node.clone(), ManageConfig::default())
        .await
        .unwrap();
    let app = restarted.router();
    assert_eq!(
        request(&app, "GET", "/node", Some(&first_session), None)
            .await
            .status(),
        StatusCode::OK
    );
    let response = request(
        &app,
        "POST",
        "/session",
        None,
        Some(json!({"password": "initial-password-1"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let second_session = credentials(&response);

    // A password typo is a field error. The signed-in session can retry.
    let wrong = request(
        &app,
        "PUT",
        "/password",
        Some(&first_session),
        Some(json!({"current_password": "incorrect", "new_password": "updated-password-2"})),
    )
    .await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(wrong).await["code"], "INVALID_ARGUMENT");

    let response = request(
        &app,
        "PUT",
        "/password",
        Some(&first_session),
        Some(
            json!({"current_password": "initial-password-1", "new_password": "updated-password-2"}),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json_body(response).await,
        json!({"authenticated": false, "local": false})
    );
    // axum-login's auth hash rejects another old session, beyond the session we logged out.
    assert_eq!(
        request(&app, "GET", "/node", Some(&second_session), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &app,
            "POST",
            "/session",
            None,
            Some(json!({"password": "initial-password-1"}))
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = request(
        &app,
        "POST",
        "/session",
        None,
        Some(json!({"password": "updated-password-2"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let new_session = credentials(&response);

    // The local recovery command uses this exact backend operation, never a core reset.
    Backend::new(store::connect(&node.database_path()).await.unwrap())
        .replace_password("recovered-password-3".into())
        .await
        .unwrap();
    assert_eq!(
        request(&app, "GET", "/node", Some(&new_session), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(node.device_id(), identity);
    assert_eq!(node.settings().await.unwrap().node_name, "test node");
}

#[tokio::test]
async fn csrf_json_and_unknown_api_fail_with_stable_errors() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let management = Management::new(node, ManageConfig::default())
        .await
        .unwrap();
    let app = management.router();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"password":"initial-password-1"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_body(response).await["code"], "MANAGEMENT_FORBIDDEN");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/session")
                .header("x-locall-request", "1")
                .header(header::ORIGIN, "https://untrusted.example")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = request(
        &app,
        "POST",
        "/session",
        None,
        Some(json!({"unexpected": true})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(response).await["code"], "INVALID_ARGUMENT");
    let response = request(&app, "GET", "/not-an-api", None, None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(response).await["code"], "NOT_FOUND");
}

#[test]
fn lan_management_requires_explicit_tls_configuration() {
    let mut config = ManageConfig {
        listen: "0.0.0.0:3000".parse().unwrap(),
        ..Default::default()
    };
    assert!(config.validate().is_err());
    config.allow_lan = true;
    assert!(config.validate().is_err());
    config.tls_certificate = Some("certificate.pem".into());
    config.tls_private_key = Some("key.pem".into());
    assert!(config.validate().is_ok());
}

#[test]
fn generated_schema_contains_each_management_operation() {
    let schema = serde_json::to_value(locall_manage::openapi()).unwrap();
    for (path, methods) in [
        ("/setup", vec!["get", "post"]),
        ("/session/launch", vec!["post"]),
        ("/session", vec!["get", "post", "delete"]),
        ("/runtime/start", vec!["post"]),
        ("/runtime/stop", vec!["post"]),
        ("/links", vec!["get"]),
        ("/links/history", vec!["get"]),
        ("/links/paths", vec!["get"]),
        ("/links/paths/{session}", vec!["post"]),
        ("/links/relays/{host}/probe", vec!["post"]),
        ("/links/check/{peer_id}", vec!["post"]),
        ("/links/reprobe", vec!["post"]),
        ("/services", vec!["get", "post"]),
        ("/services/{service_id}/preview", vec!["post"]),
        ("/entries", vec!["get", "post"]),
        ("/pairings/{pairing_id}/confirm", vec!["post"]),
        ("/settings", vec!["get", "patch"]),
        ("/hosting", vec!["get", "patch"]),
        ("/diagnostics", vec!["get"]),
        ("/diagnostics/export", vec!["get"]),
    ] {
        for method in methods {
            assert!(schema["paths"][format!("/api/v1{path}")][method].is_object());
        }
    }
    assert!(schema["components"]["schemas"]["CoreError"].is_object());
}

#[tokio::test]
async fn link_monitor_requires_a_session_and_a_paired_device() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let management = Management::new(node.clone(), ManageConfig::default())
        .await
        .unwrap();
    let app = management.router();
    let login = request(
        &app,
        "POST",
        "/session/local",
        None,
        Some(json!({ "token": management.local_token() })),
    )
    .await;
    let login = credentials(&login);
    assert_eq!(
        request(&app, "GET", "/links", None, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let session = Some(&login);
    assert_eq!(
        request(&app, "GET", "/links", session, None).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        request(&app, "POST", "/links/reprobe", session, None)
            .await
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    node.update_settings(locall_core::UpdateSettings {
        infrastructure_mode: Some("private".into()),
        address_probes: Some(locall_core::AddressProbes::Disabled),
        ..Default::default()
    })
    .await
    .unwrap();
    node.start_runtime().await.unwrap();
    let report = json_body(request(&app, "GET", "/links", session, None).await).await;
    assert_eq!(report["infrastructure_mode"], "private");
    assert_eq!(report["relays"], json!([]));
    assert_eq!(report["probes_enabled"], false);
    assert_eq!(
        json_body(request(&app, "GET", "/links/paths", session, None).await).await,
        json!([])
    );
    let stale = request(
        &app,
        "POST",
        "/links/paths/old",
        session,
        Some(json!({"action": "auto"})),
    )
    .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(json_body(stale).await["code"], "PATH_SESSION_GONE");
    assert_eq!(
        request(
            &app,
            "GET",
            "/links/history?peer_id=x&service_id=y",
            session,
            None
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    for (method, path) in [
        ("GET", "/links/history?peer_id=x"),
        ("POST", "/links/check/x"),
    ] {
        assert_eq!(
            request(&app, method, path, session, None).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        request(&app, "POST", "/links/reprobe", session, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let after = json_body(request(&app, "GET", "/links", session, None).await).await;
    assert_eq!(report["started_at"], after["started_at"]);
    node.stop_runtime().await.unwrap();
}

#[tokio::test]
async fn diagnostics_preview_and_download_include_access_without_private_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let management = Management::new(node.clone(), ManageConfig::default())
        .await
        .unwrap();
    let app = management.router();
    let login = request(
        &app,
        "POST",
        "/session/local",
        None,
        Some(json!({"token": management.local_token()})),
    )
    .await;
    let session = credentials(&login);
    let pool = store::connect(&node.database_path()).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO devices(peer_id,name,alias,pairing_id,paired_at,mutual)
          VALUES('peer','private-name','NAS','private-pair',0,1);
        INSERT INTO remote_services(peer_id,id,name,target_generation,available,link_mode,endpoints)
          VALUES('peer','remote','控制台',1,1,'tcp',
            '[{"id":"web","port":8080,"state":"ready","web_url":"http://localhost:8080/?private-query#private-fragment"}]');
        INSERT INTO entries(id,peer_id,service_id,endpoint_id,listen_addr,enabled)
          VALUES('entry','peer','remote','web','127.0.0.1:18080',1);
        INSERT INTO services(id,name,kind,program)
          VALUES('local','本机程序','program',
            '{"executable":"/private-bin/app","directory":"/private-dir","arguments":["--private-arg"]}');
        INSERT INTO service_endpoints(id,service_id,target,web_url)
          VALUES('local-web','local','127.0.0.1:9000','http://localhost:9000/?private-query#private-fragment');
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let get = |path| request(&app, "GET", path, Some(&session), None);
    let paused = request(
        &app,
        "PATCH",
        "/entries/entry",
        Some(&session),
        Some(json!({"enabled": false})),
    )
    .await;
    let paused = json_body(paused).await;
    assert_eq!(paused, json_body(get("/entries").await).await[0]);
    let preview = json_body(get("/diagnostics").await).await;
    let download = get("/diagnostics/export").await;
    assert_eq!(
        download.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"locall-diagnostics.json\""
    );
    assert_eq!(json_body(download).await, preview);
    let entry = &preview["entries"][0];
    assert_eq!(entry["status"], "stopped");
    assert_eq!(entry["access"], "paused");
    assert_eq!(entry["access"], paused["access"]);
    assert_eq!(entry["service_name"], "控制台");
    assert_eq!(preview["devices"][0]["name"], "NAS");
    assert_eq!(
        preview["services"][0]["endpoints"][0],
        json!({"id": "local-web", "state": "ready"})
    );
    assert!(!preview.to_string().contains("private-"));
}

#[tokio::test]
async fn a_paused_group_remains_manageable_after_a_different_channel_becomes_primary() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let pool = store::connect(&node.database_path()).await.unwrap();
    // The new plan promotes the second channel to the base port. Neither saved
    // listener matches both the channel identity and its current port.
    sqlx::raw_sql(r#"
        INSERT INTO devices(peer_id,name,pairing_id,paired_at,mutual) VALUES('peer','NAS','pair',0,1);
        INSERT INTO remote_services(peer_id,id,name,target_generation,available,endpoints,adapter)
          VALUES('peer','app','应用',1,1,
            '[{"id":"b","channel":"second","port":8080,"state":"ready"},
              {"id":"a","channel":"first","port":8081,"state":"ready"}]',
            '{"id":"app","digest":"v2"}');
        INSERT INTO entries(id,peer_id,service_id,endpoint_id,listen_addr,enabled) VALUES
          ('saved-a','peer','app','a','127.0.0.1:8080',0),
          ('saved-b','peer','app','b','127.0.0.1:8081',0);
    "#).execute(&pool).await.unwrap();
    let views = locall_manage::EntryViews::list(&node)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(views.entries.len(), 2);
    assert!(
        views
            .entries
            .iter()
            .all(|v| !v.primary && v.access == locall_manage::EntryAccess::Paused)
    );
    node.delete_entry(&views.entries[0].entry.id).await.unwrap();
    assert!(node.entries().await.unwrap().is_empty());
}

#[tokio::test]
async fn embedded_host_receives_a_bound_ephemeral_management_address() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let config = ManageConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let management = Management::new(node, config).await.unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let (address, server) = management.bind(shutdown.clone()).await.unwrap();
    assert!(address.ip().is_loopback());
    assert_ne!(address.port(), 0);
    // bind() promises an already reserved listener, not a guessed future port.
    drop(tokio::net::TcpStream::connect(address).await.unwrap());
    shutdown.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn local_host_authenticates_without_setup_and_keeps_remote_password_independent() {
    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    let management = Management::new(node.clone(), ManageConfig::default())
        .await
        .unwrap();
    let token = management.local_token();
    let app = management.router();
    let response = request(
        &app,
        "POST",
        "/session/local",
        None,
        Some(json!({"token": "wrong"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let remote = Request::builder()
        .method("POST")
        .uri("/api/v1/session/local")
        .header("content-type", "application/json")
        .header("x-locall-request", "1")
        .extension(axum::extract::ConnectInfo(
            "192.0.2.1:1234".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .body(Body::from(
            serde_json::to_vec(&json!({"token": token})).unwrap(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(remote).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let response = request(
        &app,
        "POST",
        "/session/local",
        None,
        Some(json!({"token": token})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let local_session = credentials(&response);
    assert_eq!(
        json_body(response).await,
        json!({"authenticated": true, "local": true})
    );
    assert_eq!(
        json_body(request(&app, "GET", "/session", Some(&local_session), None).await).await,
        json!({"authenticated": true, "local": true})
    );
    assert!(management.setup_token().await.is_none());
    let settings =
        json_body(request(&app, "GET", "/settings", Some(&local_session), None).await).await;
    assert_eq!(settings["management_listen"], "127.0.0.1:13131");
    assert_eq!(settings["management_pending"], false);
    let saved = node.settings().await.unwrap();
    let hosting =
        json_body(request(&app, "GET", "/hosting", Some(&local_session), None).await).await;
    assert_eq!(hosting["supported"], false);
    assert_eq!(hosting["enabled"], saved.start_on_boot);
    let denied = json_body(
        request(
            &app,
            "PATCH",
            "/hosting",
            Some(&local_session),
            Some(json!({"enabled": true})),
        )
        .await,
    )
    .await;
    assert_eq!(denied["code"], "HOST_UNAVAILABLE");
    assert_eq!(denied["message"], hosting["reason"]);
    assert_eq!(node.settings().await.unwrap(), saved);
    // Bad fields take precedence over the unavailable host, and neither error saves a partial patch.
    for (name, code) in [("   ", "INVALID_ARGUMENT"), ("changed", "HOST_UNAVAILABLE")] {
        let response = request(
            &app,
            "PATCH",
            "/settings",
            Some(&local_session),
            Some(json!({"node_name": name, "start_on_boot": true, "keep_running": false})),
        )
        .await;
        assert_eq!(json_body(response).await["code"], code);
        assert_eq!(node.settings().await.unwrap(), saved);
    }
    let response = request(
        &app,
        "PATCH",
        "/settings",
        Some(&local_session),
        Some(json!({"management_listen": "127.0.0.1:14141"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let updated = json_body(response).await;
    assert_eq!(updated["management_listen"], "127.0.0.1:14141");
    assert_eq!(updated["management_pending"], true);
    assert_eq!(updated["network_pending"], json!([]));
    let response = request(
        &app,
        "PUT",
        "/password",
        Some(&local_session),
        Some(json!({"new_password": "remote-password-1"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let local_session = response
        .headers()
        .get(header::SET_COOKIE)
        .map(|_| credentials(&response))
        .unwrap_or(local_session);
    assert_eq!(
        json_body(response).await,
        json!({"authenticated": true, "local": true})
    );
    assert_eq!(
        request(&app, "GET", "/services", Some(&local_session), None)
            .await
            .status(),
        StatusCode::OK
    );
    let response = request(
        &app,
        "POST",
        "/session",
        None,
        Some(json!({"password": "remote-password-1"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let remote_session = credentials(&response);
    assert_eq!(
        json_body(response).await,
        json!({"authenticated": true, "local": false})
    );
    assert_eq!(
        json_body(request(&app, "GET", "/session", Some(&remote_session), None).await).await,
        json!({"authenticated": true, "local": false})
    );
    request(&app, "POST", "/runtime/stop", Some(&local_session), None).await;
    assert!(!node.settings().await.unwrap().keep_running);

    // Local entry presentation uses saved directory metadata even while forwarding is stopped.
    let pool = store::connect(&node.database_path()).await.unwrap();
    sqlx::query("INSERT INTO devices(peer_id,name,pairing_id,paired_at,mutual) VALUES('cached-peer','NAS','cached-pair',0,1),('other','PC','other-pair',0,1)")
        .execute(&pool).await.unwrap();
    node.set_remote_services(
        "cached-peer",
        vec![locall_core::RemoteService {
            enabled: true,
            adapter: None,
            expires_at: None,
            link_mode: locall_core::LinkMode::Udp,
            parallel: Default::default(),
            peer_id: "cached-peer".into(),
            id: "cached-service".into(),
            name: "管理控制台".into(),
            endpoints: vec![locall_core::RemoteEndpoint {
                protocol: locall_core::Protocol::Tcp,
                channel: None,
                id: "cached-service".into(),
                name: None,
                web_url: Some("http://localhost:8080/admin?q=value#view".into()),
                port: 8080,
                state: locall_core::EndpointState::Ready,
            }],
            target_generation: 1,
            available: true,
        }],
    )
    .await
    .unwrap();
    let response = request(&app, "GET", "/remote-services", Some(&local_session), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let services = json_body(response).await;
    assert_eq!(services[0]["id"], "cached-service");
    assert_eq!(services[0]["available"], false);
    let scoped = |path| request(&app, "GET", path, Some(&local_session), None);
    assert_eq!(
        json_body(scoped("/remote-services?peer_id=cached-peer").await).await,
        services
    );
    assert_eq!(
        json_body(scoped("/remote-services?peer_id=other").await).await,
        json!([])
    );
    for path in [
        "/remote-services?peer_id=cached-peer&refresh=true",
        "/remote-services?refresh=true",
    ] {
        assert_eq!(json_body(scoped(path).await).await["code"], "CORE_STOPPED");
    }
    sqlx::query("INSERT INTO entries(id,peer_id,service_id,endpoint_id,listen_addr,enabled) VALUES('cached-entry','cached-peer','cached-service','cached-service','127.0.0.1:18080',0)")
        .execute(&pool).await.unwrap();
    let updated = request(
        &app,
        "PATCH",
        "/devices/cached-peer",
        Some(&local_session),
        Some(json!({"alias": "家里 NAS"})),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated = json_body(updated).await;
    assert_eq!(updated["name"], "家里 NAS");
    assert_eq!(updated["reported_name"], "NAS");
    let entries =
        json_body(request(&app, "GET", "/entries", Some(&local_session), None).await).await;
    assert_eq!(entries[0]["id"], "cached-entry");
    assert_eq!(entries[0]["service_name"], "管理控制台");
    assert_eq!(entries[0]["link_mode"], "udp");
    assert_eq!(entries[0]["peer_name"], "家里 NAS");
    assert_eq!(entries[0]["access"], "paused");
    assert_eq!(
        entries[0]["web_url"],
        "http://127.0.0.1:18080/admin?q=value#view"
    );

    // Password login on the same browser session must drop local-only actions.
    let login = request(
        &app,
        "POST",
        "/session",
        Some(&local_session),
        Some(json!({"password": "remote-password-1"})),
    )
    .await;
    assert_eq!(login.status(), StatusCode::OK);
    let session = login
        .headers()
        .get(header::SET_COOKIE)
        .map(|_| credentials(&login))
        .unwrap_or(local_session);
    assert_eq!(
        json_body(request(&app, "GET", "/session", Some(&session), None).await).await["local"],
        false
    );
    assert_eq!(
        request(&app, "POST", "/host/stop", Some(&session), None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let restarted = Management::new(node, ManageConfig::default())
        .await
        .unwrap();
    assert_ne!(restarted.local_token(), token);
    assert_eq!(
        request(
            &restarted.router(),
            "POST",
            "/session/local",
            None,
            Some(json!({"token": token}))
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn launch_ticket_is_single_use_and_neither_session_half_grants_access() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(dir.path())).await.unwrap();
    let host = Management::new(node, ManageConfig::default())
        .await
        .unwrap();
    let app = host.router();
    let ticket = json_body(
        request(
            &app,
            "POST",
            "/session/launch",
            None,
            Some(json!({"token": host.local_token()})),
        )
        .await,
    )
    .await["ticket"]
        .clone();
    let redeem = || {
        request(
            &app,
            "POST",
            "/session/local",
            None,
            Some(json!({"token": ticket})),
        )
    };
    let (one, two) = tokio::join!(redeem(), redeem());
    let (ok, reused) = if one.status().is_success() {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(reused.status(), StatusCode::FORBIDDEN);
    let session = credentials(&ok);
    let set_cookie = ok.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.contains("Path=/api/v1") && set_cookie.contains("HttpOnly"));
    let cookie_only = Session {
        proof: String::new(),
        ..session.clone()
    };
    let status = request(&app, "GET", "/session", Some(&cookie_only), None).await;
    assert!(!status.headers().contains_key(locall_manage::SESSION_HEADER));
    assert_eq!(json_body(status).await["authenticated"], false);
    for (method, path) in [
        ("GET", "/node"),
        ("POST", "/runtime/stop"),
        ("DELETE", "/session"),
    ] {
        assert_eq!(
            request(&app, method, path, Some(&cookie_only), None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let second = credentials(
        &request(
            &app,
            "POST",
            "/session/local",
            None,
            Some(json!({"token":host.local_token()})),
        )
        .await,
    );
    let mixed = Session {
        proof: second.proof,
        ..session.clone()
    };
    assert_eq!(
        request(&app, "GET", "/node", Some(&mixed), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, "GET", "/node", Some(&session), None)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(&app, "DELETE", "/session", Some(&session), None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&app, "GET", "/node", Some(&session), None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}
