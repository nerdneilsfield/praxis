use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub grant_id: String,
    pub bot_id: String,
    pub session_id: String,
    pub delivery_id: String,
    pub digest: String,
    pub text: Option<String>,
    pub depth: u32,
    pub target_version: i64,
}

// Run before generic recovery writes synthetic terminal events.
pub(crate) fn recover(state: &Path) -> Result<()> {
    let db = connect(state)?;
    db.execute("UPDATE events SET payload=json_set(payload,'$.paused',json('true'))
        WHERE (session_id,seq) IN (SELECT i.session_id,i.seq FROM delivery_inbox i
            JOIN delivery_grants g USING(grant_id) WHERE i.status='queued' AND i.target_version<>g.target_version)",[])?;
    db.execute(
        "UPDATE delivery_inbox SET status='unknown' WHERE status='running'",
        [],
    )?;
    Ok(())
}

pub(crate) fn require_bot(db: &Connection, bot: &str) -> Result<()> {
    db.query_row("SELECT 1 FROM sessions WHERE id=? AND bot_instructions IS NOT NULL AND NOT workspace_bot AND archived_at IS NULL",[bot], |_| Ok(())).optional()?.ok_or_else(|| "active global Bot required".into())
}

fn authorize(db: &Connection, key: &str, r: &Request) -> Result<i64> {
    db.query_row(
        "SELECT g.target_version FROM delivery_grants g JOIN sessions s ON s.id=g.session_id
        WHERE grant_id=? AND source_key=? AND bot_id=? AND session_id=? AND NOT revoked
        AND s.bot_instructions IS NULL AND s.archived_at IS NULL AND s.parent_session IS NULL AND NOT EXISTS(SELECT 1 FROM session_forks WHERE child=s.id)",
        params![r.grant_id, key, r.bot_id, r.session_id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| "denied".into())
}

pub(crate) fn lookup(db: &Connection, key: &str, r: &Request) -> Result<Value> {
    let version = authorize(db, key, r)?;
    let row = db.query_row(
        "SELECT grant_id,session_id,digest,seq,turn_id,
            CASE WHEN status='queued' AND EXISTS (
                SELECT 1 FROM events q WHERE q.session_id=i.session_id AND q.seq=i.seq AND q.payload->>'paused'
            ) THEN 'retained'
            WHEN status='running' AND EXISTS (
                SELECT 1 FROM events d WHERE d.session_id=i.session_id AND d.turn_id=i.turn_id
                AND d.kind='decision_opened' AND NOT EXISTS (
                    SELECT 1 FROM events e WHERE e.session_id=d.session_id AND e.kind='decision_resolved'
                    AND e.payload->>'decision_id'=d.payload->>'decision_id')
            ) THEN 'waiting' ELSE status END AS status,result,target_version FROM delivery_inbox i
            WHERE source_key=? AND bot_id=? AND delivery_id=?",
        params![key,r.bot_id,r.delivery_id],
        |row| {
            if row.get::<_,String>(0)? != r.grant_id || row.get::<_,String>(1)? != r.session_id
                || row.get::<_,String>(2)? != r.digest || row.get::<_,i64>(7)?!=r.target_version {
                return Ok(json!({"status":"conflict"}));
            }
            Ok(json!({
                "target_version":version,"review_required":version!=r.target_version && row.get::<_,String>(5)?=="retained",
                "seq":row.get::<_,i64>(3)?, "turn_id":row.get::<_,Option<String>>(4)?,
                "status":row.get::<_,String>(5)?, "result":row.get::<_,Option<String>>(6)?
            }))
        },
    ).optional()?;
    Ok(row.unwrap_or_else(|| json!({"status":"missing","target_version":version})))
}

pub(crate) fn receive(
    state: &Path,
    key: &str,
    r: &Request,
    notify: impl FnOnce(&Event),
) -> Result<Value> {
    let text = r.text.as_deref().ok_or("missing text")?;
    if text.trim().is_empty() || crate::sha256_hex(text.as_bytes()) != r.digest {
        return Err("invalid delivery".into());
    }
    let _order = watched("inbox_queued").then(|| ORDER.lock().unwrap());
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let receipt = lookup(&tx, key, r)?;
    if receipt["status"] != "missing" {
        return Ok(receipt);
    }
    let stale = receipt["target_version"] != r.target_version;
    let payload = json!({"paused":stale,"target_version":r.target_version,"text":text,"from":format!("remote:{key}:{}",r.bot_id),"depth":r.depth,"delivery_id":r.delivery_id,"grant_id":r.grant_id});
    let event = insert_event_db(&tx, &r.session_id, "inbox", "inbox_queued", &payload)?;
    tx.execute("INSERT INTO delivery_inbox(source_key,bot_id,delivery_id,grant_id,session_id,digest,seq,target_version) VALUES(?,?,?,?,?,?,?,?)",params![key,r.bot_id,r.delivery_id,r.grant_id,r.session_id,r.digest,event.seq,r.target_version])?;
    let receipt = lookup(&tx, key, r)?;
    tx.commit()?;
    notify(&event);
    Ok(receipt)
}

// Claim once at the execution boundary. A crash before user_message must
// never turn the restored queue entry into a second execution.
pub(crate) fn claim(state: &Path, session: &str, seq: i64, turn: &str, from: &str) -> Result<()> {
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed=tx.execute("UPDATE delivery_inbox SET status='running',turn_id=? WHERE session_id=? AND seq=? AND status='queued'
        AND 'remote:'||source_key||':'||bot_id=? AND grant_id IN (SELECT grant_id FROM delivery_grants g WHERE NOT revoked AND g.target_version=delivery_inbox.target_version)
        AND EXISTS(SELECT 1 FROM sessions WHERE id=? AND archived_at IS NULL AND bot_instructions IS NULL)",params![turn,session,seq,from,session])?;
    if changed != 1 {
        return Err("delivery revoked or already claimed".into());
    }
    tx.execute("UPDATE events SET payload=json_set(payload,'$.paused',json('true')) WHERE session_id=? AND seq=? AND kind='inbox_queued'",params![session,seq])?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn revoke(db: &mut Connection, grant: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute(
        "UPDATE delivery_grants SET revoked=1 WHERE grant_id=?",
        [grant],
    )? == 0
    {
        return Err("unknown grant".into());
    }
    tx.execute("UPDATE events SET payload=json_set(payload,'$.paused',json('true')) WHERE (session_id,seq) IN (SELECT session_id,seq FROM delivery_inbox WHERE grant_id=? AND status='queued')",[grant])?;
    tx.execute(
        "UPDATE delivery_inbox SET status='revoked' WHERE grant_id=? AND status='queued'",
        [grant],
    )?;
    tx.commit()?;
    Ok(())
}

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
        "INSERT INTO delivery_grants VALUES('g','key','bot',?,0,0)",
        [&h.session],
    )?;
    let mut req = Request {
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
    recover(&h.state)?;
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
    recover(&h.state)?;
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
