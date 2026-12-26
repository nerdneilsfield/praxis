use super::{delivery::*, *};
#[test]
fn receipt_loss_replay_conflict_and_revocation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace)?;
    let h = History::create(
        &workspace,
        &root.path().join("state"),
        &SessionConfig::default(),
        &json!({}),
        None,
    )?;
    let mut db = open_state(&h.state)?;
    db.execute(
        "INSERT INTO delivery_grants(grant_id,source_key,bot_id,session_id,revoked,target_version) VALUES('g','key','bot',?,0,0)",
        [&h.session],
    )?;
    let mut req = Request {
        op: "send".into(),
        review_version: None,
        parent_id: None,
        turn_id: None,
        grant_id: "g".into(),
        bot_id: "bot".into(),
        session_id: h.session.clone(),
        delivery_id: "one".into(),
        digest: crate::sha256_hex(b"task"),
        text: Some("task".into()),
        depth: 1,
        target_version: 0,
    };
    let first = receive(&h.state, "key", &req, |_| {})?;
    let replay = receive(&h.state, "key", &req, |_| panic!("duplicate notification"))?;
    assert_eq!(first["seq"], replay["seq"]);
    assert_eq!(pending_inbox_messages(&h.state, &h.session)?.len(), 1);
    assert!(lookup(&db, "wrong", &req).is_err());
    req.digest = crate::sha256_hex(b"different");
    assert_eq!(lookup(&db, "key", &req)?["status"], "conflict");
    req.digest = crate::sha256_hex(b"task");
    let seq = first["seq"].as_i64().unwrap();
    claim(&h.state, &h.session, seq, "t1", "remote:key:bot")?;
    assert!(pending_inbox_messages(&h.state, &h.session)?.is_empty());
    assert!(claim(&h.state, &h.session, seq, "t2", "remote:key:bot").is_err());
    publish(
        &h.state,
        &h.session,
        "t1",
        "turn_finished",
        &json!({"text":"done"}),
        |_| {},
    )?;
    assert_eq!(lookup(&db, "key", &req)?["result"], "done");
    req.delivery_id = "interrupted".into();
    let interrupted = receive(&h.state, "key", &req, |_| {})?;
    claim(
        &h.state,
        &h.session,
        interrupted["seq"].as_i64().unwrap(),
        "interrupted",
        "remote:key:bot",
    )?;
    delivery::recover(&h.state)?;
    publish(
        &h.state,
        &h.session,
        "interrupted",
        "turn_failed",
        &json!({"reason":"restart"}),
        |_| {},
    )?;
    assert_eq!(lookup(&db, "key", &req)?["status"], "unknown");
    req.delivery_id = "two".into();
    let second = receive(&h.state, "key", &req, |_| {})?;
    publish(
        &h.state,
        &h.session,
        "t4",
        "inbox_redirected",
        &json!({"text":"new goal"}),
        |_| {},
    )?;
    assert_eq!(lookup(&db, "key", &req)?["review_required"], true);
    assert!(
        claim(
            &h.state,
            &h.session,
            second["seq"].as_i64().unwrap(),
            "stale",
            "remote:key:bot"
        )
        .is_err()
    );
    req.delivery_id = "late".into();
    let late = receive(&h.state, "key", &req, |_| {})?;
    assert_eq!(late["status"], "retained");
    assert_eq!(late["target_version"], 1);
    delivery::recover(&h.state)?;
    assert_eq!(lookup(&db, "key", &req)?["review_required"], true);
    req.delivery_id = "fresh".into();
    req.target_version = 1;
    let fresh = receive(&h.state, "key", &req, |_| {})?;
    assert_eq!(fresh["status"], "queued");
    revoke(&mut db, "g")?;
    assert!(
        claim(
            &h.state,
            &h.session,
            fresh["seq"].as_i64().unwrap(),
            "t3",
            "remote:key:bot"
        )
        .is_err()
    );
    assert!(lookup(&db, "key", &req).is_err());
    Ok(())
}
