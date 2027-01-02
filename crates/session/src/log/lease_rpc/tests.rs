use super::*;

#[test]
fn coordinator_acquires_fences_renews_and_releases() {
    let coordinator = LeaseCoordinator::new();
    let epoch = coordinator
        .acquire("s1", "owner-a", 10_000)
        .expect("acquire");
    assert_eq!(epoch, 1);
    assert!(coordinator.acquire("s1", "owner-b", 10_000).is_err());
    assert!(coordinator.verify("s1", "owner-b", 1).is_err());
    assert!(coordinator.verify("s1", "owner-a", 2).is_err());
    assert_eq!(coordinator.verify("s1", "owner-a", 1).expect("verify"), 1);
    assert_eq!(
        coordinator
            .renew("s1", "owner-a", 1, 10_000)
            .expect("renew"),
        1
    );
    coordinator.release("s1", "owner-a", 1).expect("release");
    assert!(coordinator.verify("s1", "owner-a", 1).is_err());
    let next = coordinator
        .acquire("s1", "owner-b", 10_000)
        .expect("takeover");
    assert_eq!(next, 2);
    assert!(coordinator.verify("s1", "owner-a", 1).is_err());
    assert!(coordinator.acquire("bad/id", "owner-a", 10_000).is_err());
    assert!(coordinator.acquire("s2", "owner-a", 0).is_err());
}

#[test]
fn coordinator_takeover_after_expiry_increments_epoch() {
    let coordinator = LeaseCoordinator::new();
    coordinator.acquire("s1", "owner-a", 30).expect("acquire");
    std::thread::sleep(Duration::from_millis(60));
    assert!(coordinator.verify("s1", "owner-a", 1).is_err());
    assert!(coordinator.renew("s1", "owner-a", 1, 1000).is_err());
    let next = coordinator
        .acquire("s1", "owner-b", 10_000)
        .expect("takeover");
    assert_eq!(next, 2);
    assert!(coordinator.acquire("s1", "owner-c", 10_000).is_err());
}

#[test]
fn coordinator_state_file_survives_restart_and_keeps_epochs_monotonic() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-lease-state-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let path = dir.join("leases.json");
    let first = LeaseCoordinator::with_state_file(&path).expect("first coordinator");
    assert_eq!(first.acquire("s1", "owner-a", 10_000).expect("acquire"), 1);
    assert!(path.is_file(), "acquire must persist the state file");

    let restarted = LeaseCoordinator::with_state_file(&path).expect("restart coordinator");
    assert_eq!(
        restarted
            .verify("s1", "owner-a", 1)
            .expect("verify after restart"),
        1
    );
    assert!(restarted.acquire("s1", "owner-b", 10_000).is_err());
    restarted
        .renew("s1", "owner-a", 1, 10_000)
        .expect("renew after restart");
    restarted
        .release("s1", "owner-a", 1)
        .expect("release after restart");
    assert!(restarted.verify("s1", "owner-a", 1).is_err());

    let third = LeaseCoordinator::with_state_file(&path).expect("third coordinator");
    assert!(third.verify("s1", "owner-a", 1).is_err());
    assert_eq!(
        third
            .acquire("s1", "owner-b", 10_000)
            .expect("takeover after restart"),
        2
    );

    let bad_version = dir.join("bad-version.json");
    std::fs::write(&bad_version, r#"{"version":99,"records":{}}"#).expect("write bad version");
    assert!(LeaseCoordinator::with_state_file(&bad_version).is_err());
    let bad_json = dir.join("bad-json.json");
    std::fs::write(&bad_json, "{not json").expect("write bad json");
    assert!(LeaseCoordinator::with_state_file(&bad_json).is_err());
    let unsafe_session = dir.join("unsafe-session.json");
    std::fs::write(
        &unsafe_session,
        r#"{"version":1,"records":{"../x":{"epoch":1,"owner":"owner-a","expiresAtMs":1,"active":true}}}"#,
    )
    .expect("write unsafe session");
    assert!(LeaseCoordinator::with_state_file(&unsafe_session).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn http_server_round_trips_with_bearer_token_and_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("addr");
    let coordinator = Arc::new(LeaseCoordinator::new());
    let shutdown = Arc::new(AtomicBool::new(false));
    let server = {
        let coordinator = Arc::clone(&coordinator);
        let shutdown = Arc::clone(&shutdown);
        std::thread::spawn(move || {
            serve_lease_http(
                listener,
                coordinator,
                Some("secret-token".to_string()),
                Some(shutdown),
            )
        })
    };
    let endpoint = RpcEndpoint::new(
        &format!("http://{address}"),
        Some("secret-token".to_string()),
        None,
    )
    .expect("endpoint");
    let acquired = endpoint
        .call(
            "acquire",
            &json!({"session":"s1","owner":"owner-a","ttlMs":10_000}),
        )
        .expect("acquire");
    assert_eq!(acquired["epoch"], json!(1));
    let verified = endpoint
        .call(
            "verify",
            &json!({"session":"s1","owner":"owner-a","epoch":1}),
        )
        .expect("verify");
    assert_eq!(verified["ok"], json!(true));
    let released = endpoint
        .call(
            "release",
            &json!({"session":"s1","owner":"owner-a","epoch":1}),
        )
        .expect("release");
    assert_eq!(released["ok"], json!(true));

    let unauthorized = RpcEndpoint::new(
        &format!("http://{address}"),
        Some("wrong".to_string()),
        None,
    )
    .expect("endpoint");
    assert!(unauthorized
        .call(
            "verify",
            &json!({"session":"s1","owner":"owner-a","epoch":1})
        )
        .is_err());
    shutdown.store(true, Ordering::Relaxed);
    server
        .join()
        .expect("server thread")
        .expect("server result");
}

struct ClusterNode {
    coordinator: Arc<LeaseCoordinator>,
    shutdown: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

fn wait_until(timeout_ms: u64, label: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {label}");
}

fn active_leader(nodes: &[ClusterNode]) -> Option<usize> {
    let leaders: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.server.is_some())
        .filter_map(|(index, node)| {
            let (_, status) = node.coordinator.raft_status();
            (status["role"] == json!("leader")).then_some(index)
        })
        .collect();
    (leaders.len() == 1).then(|| leaders[0])
}

fn stop_cluster_node(node: &mut ClusterNode) {
    node.shutdown.store(true, Ordering::Relaxed);
    if let Some(server) = node.server.take() {
        server
            .join()
            .expect("node server thread")
            .expect("node server");
    }
}

fn post_cluster(base: &str, path: &str, body: &Value, token: &str) -> (u16, Value) {
    let client = Client::new(ClientOptions {
        timeout: REQUEST_TIMEOUT,
        max_bytes: MAX_HTTP_BODY + MAX_HTTP_HEAD,
        ..ClientOptions::default()
    })
    .expect("test client");
    post_json_status(&client, base, path, body, Some(token)).expect("cluster POST")
}

#[test]
fn cluster_replicates_leases_and_fails_over_with_quorum() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-lease-cluster-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let listeners: Vec<TcpListener> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("bind"))
        .collect();
    let urls: Vec<String> = listeners
        .iter()
        .map(|listener| format!("http://{}", listener.local_addr().expect("addr")))
        .collect();
    let token = "cluster-secret".to_string();
    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let peers: Vec<String> = urls
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, url)| url.clone())
            .collect();
        let state_file = dir.join(format!("node-{index}.json"));
        let coordinator = Arc::new(
            LeaseCoordinator::with_cluster(
                Some(state_file.clone()),
                urls[index].clone(),
                peers,
                Some(token.clone()),
            )
            .expect("cluster coordinator"),
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = {
            let coordinator = Arc::clone(&coordinator);
            let shutdown = Arc::clone(&shutdown);
            let token = Some(token.clone());
            std::thread::spawn(move || {
                serve_lease_http(listener, coordinator, token, Some(shutdown))
            })
        };
        nodes.push(ClusterNode {
            coordinator,
            shutdown,
            server: Some(server),
        });
    }

    wait_until(8_000, "initial leader", || active_leader(&nodes).is_some());
    let first_leader = active_leader(&nodes).expect("leader");
    wait_until(3_000, "followers learn first leader", || {
        nodes.iter().enumerate().all(|(index, node)| {
            index == first_leader
                || node.coordinator.leader_id().as_deref() == Some(urls[first_leader].as_str())
        })
    });

    let follower = (first_leader + 1) % 3;
    let other_follower = (first_leader + 2) % 3;
    let endpoint =
        RpcEndpoint::new(&urls[follower], Some(token.clone()), None).expect("follower endpoint");
    let acquired = endpoint
        .call(
            "acquire",
            &json!({"session":"s1","owner":"owner-a","ttlMs":30_000}),
        )
        .expect("acquire through follower");
    assert_eq!(acquired["epoch"], json!(1));

    let other_endpoint = RpcEndpoint::new(&urls[other_follower], Some(token.clone()), None)
        .expect("other follower endpoint");
    assert_eq!(
        other_endpoint
            .call(
                "verify",
                &json!({"session":"s1","owner":"owner-a","epoch":1})
            )
            .expect("verify through second follower")["ok"],
        json!(true)
    );
    assert!(other_endpoint
        .call(
            "acquire",
            &json!({"session":"s1","owner":"owner-b","ttlMs":30_000})
        )
        .is_err());

    stop_cluster_node(&mut nodes[first_leader]);
    let second_leader = {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut elected = None;
        while Instant::now() < deadline {
            if let Some(index) = active_leader(&nodes) {
                elected = Some(index);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if elected.is_none() {
            for (index, node) in nodes.iter().enumerate() {
                let (_, status) = node.coordinator.raft_status();
                eprintln!(
                    "node {index} alive={} status={status}",
                    node.server.is_some()
                );
            }
        }
        elected.expect("new leader after failover")
    };
    assert_ne!(second_leader, first_leader);
    wait_until(3_000, "followers learn second leader", || {
        nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.server.is_some())
            .all(|(_, node)| {
                node.coordinator.leader_id().as_deref() == Some(urls[second_leader].as_str())
            })
    });

    let remaining_follower = (0..3)
        .find(|index| *index != first_leader && *index != second_leader)
        .expect("remaining follower");
    let surviving_endpoint = RpcEndpoint::new(&urls[remaining_follower], Some(token.clone()), None)
        .expect("surviving follower endpoint");
    assert_eq!(
        surviving_endpoint
            .call(
                "verify",
                &json!({"session":"s1","owner":"owner-a","epoch":1})
            )
            .expect("verify after failover")["ok"],
        json!(true)
    );
    surviving_endpoint
        .call(
            "renew",
            &json!({"session":"s1","owner":"owner-a","epoch":1,"ttlMs":30_000}),
        )
        .expect("renew after failover");
    surviving_endpoint
        .call(
            "release",
            &json!({"session":"s1","owner":"owner-a","epoch":1}),
        )
        .expect("release after failover");
    let takeover = surviving_endpoint
        .call(
            "acquire",
            &json!({"session":"s1","owner":"owner-b","ttlMs":30_000}),
        )
        .expect("takeover after failover");
    assert_eq!(takeover["epoch"], json!(2));
    assert_eq!(
        surviving_endpoint
            .call(
                "verify",
                &json!({"session":"s1","owner":"owner-b","epoch":2})
            )
            .expect("verify epoch 2")["ok"],
        json!(true)
    );

    // With two of three nodes down the surviving leader has no quorum and
    // must refuse reads and writes instead of serving a stale lease.
    stop_cluster_node(&mut nodes[remaining_follower]);
    let lone_endpoint = RpcEndpoint::new(&urls[second_leader], Some(token.clone()), None)
        .expect("lone leader endpoint");
    assert!(lone_endpoint
        .call(
            "verify",
            &json!({"session":"s1","owner":"owner-b","epoch":2})
        )
        .is_err());
    assert!(lone_endpoint
        .call(
            "acquire",
            &json!({"session":"s2","owner":"owner-c","ttlMs":30_000})
        )
        .is_err());
    for index in 0..3 {
        let bytes =
            std::fs::read(dir.join(format!("node-{index}.json"))).expect("cluster state file");
        let state: Value = serde_json::from_slice(&bytes).expect("state JSON");
        assert_eq!(state["version"], json!(1));
        assert!(
            state["log"]
                .as_array()
                .is_some_and(|entries| !entries.is_empty()),
            "node {index} should persist its replicated log"
        );
        assert!(state["commitIndex"].as_u64().unwrap_or(0) >= 1);
    }

    for node in &mut nodes {
        stop_cluster_node(node);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cluster_compacts_log_and_installs_snapshot_on_a_stale_follower() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-lease-snapshot-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let listeners: Vec<TcpListener> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("bind"))
        .collect();
    let urls: Vec<String> = listeners
        .iter()
        .map(|listener| format!("http://{}", listener.local_addr().expect("addr")))
        .collect();
    let token = "snapshot-secret".to_string();
    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let peers: Vec<String> = urls
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, url)| url.clone())
            .collect();
        let state_file = dir.join(format!("node-{index}.json"));
        let coordinator = Arc::new(
            LeaseCoordinator::with_cluster(
                Some(state_file),
                urls[index].clone(),
                peers,
                Some(token.clone()),
            )
            .expect("cluster coordinator"),
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = {
            let coordinator = Arc::clone(&coordinator);
            let shutdown = Arc::clone(&shutdown);
            let token = Some(token.clone());
            std::thread::spawn(move || {
                serve_lease_http(listener, coordinator, token, Some(shutdown))
            })
        };
        nodes.push(ClusterNode {
            coordinator,
            shutdown,
            server: Some(server),
        });
    }

    wait_until(8_000, "snapshot test leader", || {
        active_leader(&nodes).is_some()
    });
    let leader = active_leader(&nodes).expect("leader");
    wait_until(3_000, "snapshot test followers learn leader", || {
        nodes.iter().enumerate().all(|(index, node)| {
            index == leader
                || node.coordinator.leader_id().as_deref() == Some(urls[leader].as_str())
        })
    });
    let stale = (leader + 1) % 3;
    stop_cluster_node(&mut nodes[stale]);
    std::thread::sleep(Duration::from_millis(80));

    let endpoint =
        RpcEndpoint::new(&urls[leader], Some(token.clone()), None).expect("leader endpoint");
    for index in 0..40u64 {
        endpoint
            .call(
                "acquire",
                &json!({
                    "session": format!("snapshot-s{index}"),
                    "owner": "owner-snapshot",
                    "ttlMs": 120_000
                }),
            )
            .expect("acquire while one follower is down");
    }
    let (_, status) = nodes[leader].coordinator.raft_status();
    let leader_snapshot = status["snapshotIndex"].as_u64().unwrap_or(0);
    let leader_commit = status["commitIndex"].as_u64().unwrap_or(0);
    assert!(
        leader_snapshot >= LOG_COMPACT_THRESHOLD as u64,
        "leader should compact after {LOG_COMPACT_THRESHOLD} entries, status={status}"
    );
    assert!(
        status["logLength"].as_u64().unwrap_or(99) < LOG_COMPACT_THRESHOLD as u64,
        "leader log should be truncated after compaction, status={status}"
    );
    assert!(leader_commit >= 40, "all acquires should commit: {status}");

    let address = urls[stale]
        .strip_prefix("http://")
        .expect("http url")
        .to_string();
    let listener = TcpListener::bind(&address).expect("rebind stale follower");
    {
        let cluster = nodes[stale].coordinator.cluster.as_ref().expect("cluster");
        let mut runtime = cluster
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.election_deadline = Instant::now() + Duration::from_secs(5);
    }
    let shutdown = Arc::new(AtomicBool::new(false));
    let server = {
        let coordinator = Arc::clone(&nodes[stale].coordinator);
        let shutdown = Arc::clone(&shutdown);
        let token = Some(token.clone());
        std::thread::spawn(move || serve_lease_http(listener, coordinator, token, Some(shutdown)))
    };
    nodes[stale].shutdown = shutdown;
    nodes[stale].server = Some(server);

    let state_path = dir.join(format!("node-{stale}.json"));
    wait_until(8_000, "stale follower snapshot catch-up", || {
        let Ok(bytes) = std::fs::read(&state_path) else {
            return false;
        };
        let Ok(state) = serde_json::from_slice::<Value>(&bytes) else {
            return false;
        };
        state["snapshotIndex"].as_u64().unwrap_or(0) > 0
            && state["commitIndex"].as_u64().unwrap_or(0) >= leader_commit
            && state["records"].get("snapshot-s39").is_some()
    });
    let bytes = std::fs::read(&state_path).expect("stale state file");
    let state: Value = serde_json::from_slice(&bytes).expect("stale state JSON");
    assert_eq!(
        state["records"]["snapshot-s39"]["owner"],
        json!("owner-snapshot")
    );

    for node in &mut nodes {
        stop_cluster_node(node);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cluster_changes_membership_and_admits_a_joining_node() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-lease-membership-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let listeners: Vec<TcpListener> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("bind"))
        .collect();
    let urls: Vec<String> = listeners
        .iter()
        .map(|listener| format!("http://{}", listener.local_addr().expect("addr")))
        .collect();
    let token = "membership-secret".to_string();
    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let peers: Vec<String> = urls
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, url)| url.clone())
            .collect();
        let coordinator = Arc::new(
            LeaseCoordinator::with_cluster(
                Some(dir.join(format!("node-{index}.json"))),
                urls[index].clone(),
                peers,
                Some(token.clone()),
            )
            .expect("cluster coordinator"),
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = {
            let coordinator = Arc::clone(&coordinator);
            let shutdown = Arc::clone(&shutdown);
            let token = Some(token.clone());
            std::thread::spawn(move || {
                serve_lease_http(listener, coordinator, token, Some(shutdown))
            })
        };
        nodes.push(ClusterNode {
            coordinator,
            shutdown,
            server: Some(server),
        });
    }

    wait_until(8_000, "membership test leader", || {
        active_leader(&nodes).is_some()
    });
    let leader = active_leader(&nodes).expect("leader");
    wait_until(3_000, "membership test followers learn leader", || {
        nodes.iter().enumerate().all(|(index, node)| {
            index == leader
                || node.coordinator.leader_id().as_deref() == Some(urls[leader].as_str())
        })
    });

    let removed = (leader + 1) % 3;
    let remaining = (leader + 2) % 3;
    let (status, removed_reply) = post_cluster(
        &urls[remaining],
        "/raft/membership",
        &json!({"remove": urls[removed]}),
        &token,
    );
    assert_eq!(status, 200, "remove reply: {removed_reply}");
    assert_eq!(removed_reply["ok"], json!(true));
    assert_eq!(removed_reply["members"].as_array().map(Vec::len), Some(2));
    wait_until(5_000, "removed node learns it left", || {
        let (_, status) = nodes[removed].coordinator.raft_status();
        status["members"]
            .as_array()
            .is_some_and(|members| !members.iter().any(|member| member == &json!(urls[removed])))
    });
    let (_, leader_status) = nodes[leader].coordinator.raft_status();
    let leader_term = leader_status["term"].as_u64().unwrap_or(0);
    assert_eq!(leader_status["members"].as_array().map(Vec::len), Some(2));
    std::thread::sleep(Duration::from_millis(1_200));
    let (_, after_wait) = nodes[leader].coordinator.raft_status();
    assert_eq!(after_wait["role"], json!("leader"));
    assert_eq!(after_wait["term"].as_u64(), Some(leader_term));

    let leader_endpoint =
        RpcEndpoint::new(&urls[leader], Some(token.clone()), None).expect("leader endpoint");
    leader_endpoint
        .call(
            "acquire",
            &json!({"session":"membership-s1","owner":"owner-membership","ttlMs":60_000}),
        )
        .expect("acquire with two-member quorum");

    let join_listener = TcpListener::bind("127.0.0.1:0").expect("bind joiner");
    let join_url = format!("http://{}", join_listener.local_addr().expect("addr"));
    let join_coordinator = Arc::new(
        LeaseCoordinator::with_cluster_joining(
            Some(dir.join("node-3.json")),
            join_url.clone(),
            vec![urls[leader].clone(), urls[remaining].clone()],
            Some(token.clone()),
        )
        .expect("joining coordinator"),
    );
    let join_shutdown = Arc::new(AtomicBool::new(false));
    let join_server = {
        let coordinator = Arc::clone(&join_coordinator);
        let shutdown = Arc::clone(&join_shutdown);
        let token = Some(token.clone());
        std::thread::spawn(move || {
            serve_lease_http(join_listener, coordinator, token, Some(shutdown))
        })
    };
    nodes.push(ClusterNode {
        coordinator: join_coordinator,
        shutdown: join_shutdown,
        server: Some(join_server),
    });
    std::thread::sleep(Duration::from_millis(1_000));
    let (_, join_status_before) = nodes[3].coordinator.raft_status();
    assert_eq!(
        join_status_before["role"],
        json!("follower"),
        "joining node must not campaign before being added"
    );
    assert!(
        join_status_before["commitIndex"].as_u64().unwrap_or(99) == 0,
        "joining node should not receive replication before add: {join_status_before}"
    );

    let (status, add_reply) = post_cluster(
        &urls[remaining],
        "/raft/membership",
        &json!({"add": join_url}),
        &token,
    );
    assert_eq!(status, 200, "add reply: {add_reply}");
    assert_eq!(add_reply["ok"], json!(true));
    assert_eq!(add_reply["members"].as_array().map(Vec::len), Some(3));
    wait_until(8_000, "joining node catches up", || {
        let (_, leader_status) = nodes[leader].coordinator.raft_status();
        let (_, join_status) = nodes[3].coordinator.raft_status();
        let leader_commit = leader_status["commitIndex"].as_u64().unwrap_or(99);
        join_status["commitIndex"].as_u64().unwrap_or(0) >= leader_commit
            && join_status["leaderId"] == json!(urls[leader])
            && join_status["members"].as_array().is_some_and(|members| {
                members.len() == 3 && members.iter().any(|member| member == &json!(join_url))
            })
    });
    let state: Value =
        serde_json::from_slice(&std::fs::read(dir.join("node-3.json")).expect("join state file"))
            .expect("join state JSON");
    assert!(state["records"].get("membership-s1").is_some());
    assert_eq!(state["members"].as_array().map(Vec::len), Some(3));
    assert!(state.get("pendingMembers").is_none());
    let (_, final_leader_status) = nodes[leader].coordinator.raft_status();
    assert_eq!(final_leader_status["jointMembers"], Value::Null);
    let join_endpoint =
        RpcEndpoint::new(&join_url, Some(token.clone()), None).expect("join endpoint");
    assert_eq!(
        join_endpoint
            .call(
                "verify",
                &json!({"session":"membership-s1","owner":"owner-membership","epoch":1})
            )
            .expect("verify through joined member")["ok"],
        json!(true)
    );

    for node in &mut nodes {
        stop_cluster_node(node);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn joint_quorum_requires_majorities_of_both_configurations() {
    let old = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let new = vec![
        "a".to_string(),
        "b".to_string(),
        "c".to_string(),
        "d".to_string(),
    ];
    let supported =
        |supporters: &[&str]| has_quorum(&old, Some(&new), |member| supporters.contains(&member));
    assert!(
        !supported(&["a", "b"]),
        "both old and new majorities are required"
    );
    assert!(supported(&["a", "b", "c"]));
    assert!(supported(&["a", "b", "d"]));
    assert!(!supported(&["a", "d"]));
    assert!(has_quorum(&old, None, |member| member == "a" || member == "b"));
    assert!(!has_quorum(&old, None, |member| member == "a"));
}

#[test]
fn state_file_round_trips_pending_joint_members_and_rejects_invalid() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-lease-joint-state-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("state dir");
    let valid_path = dir.join("joint.json");
    let valid = json!({
        "version": STATE_VERSION,
        "records": {},
        "term": 1,
        "votedFor": null,
        "log": [{
            "term": 1,
            "command": {"kind": "Membership", "members": ["a", "b", "c"]}
        }],
        "snapshotIndex": 0,
        "snapshotTerm": 0,
        "commitIndex": 0,
        "members": ["a", "b"],
        "pendingMembers": ["a", "b", "c"]
    });
    std::fs::write(&valid_path, serde_json::to_vec(&valid).expect("state JSON"))
        .expect("write state");
    let coordinator = LeaseCoordinator::with_state_file(&valid_path).expect("load joint state");
    {
        let inner = coordinator
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(inner.members, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            inner.pending_members,
            Some(vec!["a".to_string(), "b".to_string(), "c".to_string()])
        );
        match inner.raft.log[0].command.as_ref() {
            Some(Command::Membership { members, joint }) => {
                assert_eq!(
                    members,
                    &vec!["a".to_string(), "b".to_string(), "c".to_string()]
                );
                assert!(
                    !joint,
                    "legacy membership log entries default to final config"
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    let invalid_path = dir.join("invalid.json");
    let invalid = json!({
        "version": STATE_VERSION,
        "records": {},
        "term": 1,
        "votedFor": null,
        "log": [],
        "snapshotIndex": 0,
        "snapshotTerm": 0,
        "commitIndex": 0,
        "members": ["a", "b"],
        "pendingMembers": ["a", "b"]
    });
    std::fs::write(
        &invalid_path,
        serde_json::to_vec(&invalid).expect("state JSON"),
    )
    .expect("write invalid state");
    assert!(LeaseCoordinator::with_state_file(&invalid_path).is_err());

    let without_old_path = dir.join("missing-current.json");
    let without_old = json!({
        "version": STATE_VERSION,
        "records": {},
        "term": 1,
        "votedFor": null,
        "log": [],
        "snapshotIndex": 0,
        "snapshotTerm": 0,
        "commitIndex": 0,
        "members": [],
        "pendingMembers": ["a", "b"]
    });
    std::fs::write(
        &without_old_path,
        serde_json::to_vec(&without_old).expect("state JSON"),
    )
    .expect("write invalid state");
    assert!(LeaseCoordinator::with_state_file(&without_old_path).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cluster_prevote_avoids_term_disruption_and_reelects_after_leader_loss() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-lease-prevote-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let listeners: Vec<TcpListener> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("bind"))
        .collect();
    let urls: Vec<String> = listeners
        .iter()
        .map(|listener| format!("http://{}", listener.local_addr().expect("addr")))
        .collect();
    let token = "prevote-secret".to_string();
    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let peers: Vec<String> = urls
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, url)| url.clone())
            .collect();
        let coordinator = Arc::new(
            LeaseCoordinator::with_cluster(
                Some(dir.join(format!("node-{index}.json"))),
                urls[index].clone(),
                peers,
                Some(token.clone()),
            )
            .expect("cluster coordinator"),
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = {
            let coordinator = Arc::clone(&coordinator);
            let shutdown = Arc::clone(&shutdown);
            let token = Some(token.clone());
            std::thread::spawn(move || {
                serve_lease_http(listener, coordinator, token, Some(shutdown))
            })
        };
        nodes.push(ClusterNode {
            coordinator,
            shutdown,
            server: Some(server),
        });
    }
    wait_until(8_000, "prevote test leader", || {
        active_leader(&nodes).is_some()
    });
    let leader = active_leader(&nodes).expect("leader");
    let follower = (leader + 1) % 3;
    wait_until(3_000, "prevote test followers learn leader", || {
        nodes.iter().enumerate().all(|(index, node)| {
            index == leader
                || node.coordinator.leader_id().as_deref() == Some(urls[leader].as_str())
        })
    });
    let (_, before_leader) = nodes[leader].coordinator.raft_status();
    let (_, before_follower) = nodes[follower].coordinator.raft_status();
    let term = before_leader["term"].as_u64().expect("leader term");
    let pre_vote = json!({
        "term": term + 50,
        "candidateId": urls[leader],
        "lastLogIndex": 999,
        "lastLogTerm": term
    });
    let (status, reply) = post_cluster(&urls[follower], "/raft/prevote", &pre_vote, &token);
    assert_eq!(status, 200, "prevote reply: {reply}");
    assert_eq!(reply["voteGranted"], json!(false));
    assert_eq!(reply["term"].as_u64(), Some(term));
    let (_, after_follower) = nodes[follower].coordinator.raft_status();
    assert_eq!(after_follower["term"].as_u64(), Some(term));
    assert_eq!(after_follower["role"], json!("follower"));
    assert_eq!(before_follower["leaderId"], json!(urls[leader]));

    let (status, leader_reply) = post_cluster(&urls[leader], "/raft/prevote", &pre_vote, &token);
    assert_eq!(status, 200, "leader prevote reply: {leader_reply}");
    assert_eq!(leader_reply["voteGranted"], json!(false));
    let (_, after_leader) = nodes[leader].coordinator.raft_status();
    assert_eq!(after_leader["term"].as_u64(), Some(term));
    assert_eq!(after_leader["role"], json!("leader"));

    stop_cluster_node(&mut nodes[leader]);
    let alive: Vec<usize> = (0..3).filter(|index| *index != leader).collect();
    wait_until(
        8_000,
        "leader after stopping prevote-protected cluster",
        || {
            let leaders: Vec<usize> = alive
                .iter()
                .copied()
                .filter(|index| {
                    let (_, status) = nodes[*index].coordinator.raft_status();
                    status["role"] == json!("leader")
                })
                .collect();
            leaders.len() == 1
        },
    );
    let new_leader = alive
        .into_iter()
        .find(|index| {
            let (_, status) = nodes[*index].coordinator.raft_status();
            status["role"] == json!("leader")
        })
        .expect("new leader");
    let (_, new_status) = nodes[new_leader].coordinator.raft_status();
    assert!(new_status["term"].as_u64().unwrap_or(0) > term);
    for node in &mut nodes {
        stop_cluster_node(node);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
