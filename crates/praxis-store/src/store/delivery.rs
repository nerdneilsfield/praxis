use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Request {
    pub op: String,
    pub review_version: Option<i64>,
    pub parent_id: Option<String>,
    pub turn_id: Option<String>,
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
pub fn recover(state: &Path) -> Result<()> {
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

pub fn require_bot(db: &Connection, bot: &str) -> Result<()> {
    db.query_row("SELECT 1 FROM sessions WHERE id=? AND bot_instructions IS NOT NULL AND NOT workspace_bot AND archived_at IS NULL",[bot], |_| Ok(())).optional()?.ok_or_else(|| "active global Bot required".into())
}

fn authorize(db: &Connection, key: &str, r: &Request) -> Result<i64> {
    let scope = match r.op.as_str() {
        "send" | "followup" | "status" | "result" => "send",
        "discover" => "",
        "stop" | "steer" | "review" | "create" => r.op.as_str(),
        _ => return Err("denied".into()),
    };
    db.query_row(
        "SELECT g.target_version FROM delivery_grants g JOIN sessions s ON s.id=g.session_id
        WHERE grant_id=? AND source_key=? AND bot_id=? AND session_id=? AND NOT revoked
        AND (?5<>'create' OR s.backend='native')
        AND (?5='' OR EXISTS (SELECT 1 FROM json_each(g.scopes) WHERE value=?5)) AND s.bot_instructions IS NULL AND s.archived_at IS NULL AND s.parent_session IS NULL AND NOT EXISTS(SELECT 1 FROM session_forks WHERE child=s.id)",
        params![r.grant_id, key, r.bot_id, r.session_id,scope],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| "denied".into())
}

pub fn lookup(db: &Connection, key: &str, r: &Request) -> Result<Value> {
    let version = authorize(db, key, r)?;
    let row = db.query_row(
        "SELECT grant_id,session_id,digest,seq,turn_id,
            CASE WHEN op='steer' AND status='queued' AND (
                target_version<>?4 OR EXISTS (SELECT 1 FROM events e WHERE e.session_id=i.session_id
                AND e.turn_id=i.turn_id AND e.kind IN ('turn_finished','turn_cancelled','turn_failed'))
            ) THEN 'stale' WHEN status='queued' AND EXISTS (
                SELECT 1 FROM events q WHERE q.session_id=i.session_id AND q.seq=i.seq AND q.payload->>'paused'
            ) THEN 'retained'
            WHEN status='running' AND EXISTS (
                SELECT 1 FROM events d WHERE d.session_id=i.session_id AND d.turn_id=i.turn_id
                AND d.kind='decision_opened' AND NOT EXISTS (
                    SELECT 1 FROM events e WHERE e.session_id=d.session_id AND e.kind='decision_resolved'
                    AND e.payload->>'decision_id'=d.payload->>'decision_id')
            ) THEN 'waiting' ELSE status END AS status,result,target_version,op,parent_id,requested_turn,review_version FROM delivery_inbox i
            WHERE source_key=?1 AND bot_id=?2 AND delivery_id=?3",
        params![key,r.bot_id,r.delivery_id,version],
        |row| {
            if row.get::<_,String>(0)? != r.grant_id || row.get::<_,String>(1)? != r.session_id
                || row.get::<_,String>(2)? != r.digest || row.get::<_,i64>(7)?!=r.target_version || row.get::<_,String>(8)?!=r.op || row.get::<_,Option<String>>(9)?!=r.parent_id || row.get::<_,Option<String>>(10)?!=r.turn_id || row.get::<_,Option<i64>>(11)?!=r.review_version {
                return Ok(json!({"status":"conflict"}));
            }
            if !matches!(r.op.as_str(),"send"|"followup") {
                return Ok(json!({"status":row.get::<_,String>(5)?,"stored":row.get::<_,String>(6)?}));
            }
            Ok(json!({
                "session_id":r.session_id,"version":r.target_version,"target_version":version,"review_required":version!=r.target_version && row.get::<_,String>(5)?=="retained",
                "seq":row.get::<_,i64>(3)?, "turn_id":row.get::<_,Option<String>>(4)?,
                "status":row.get::<_,String>(5)?, "result":row.get::<_,Option<String>>(6)?
            }))
        },
    ).optional()?;
    if let Some(value) = &row
        && let Some(stored) = value["stored"].as_str()
    {
        let mut reply: Value = serde_json::from_str(stored)?;
        reply["status"] = value["status"].clone();
        return Ok(reply);
    }
    Ok(row.unwrap_or_else(|| json!({"status":"missing","target_version":version})))
}

pub fn receive(state: &Path, key: &str, r: &Request, notify: impl FnOnce(&Event)) -> Result<Value> {
    if !matches!(r.op.as_str(), "send" | "followup")
        || r.parent_id.is_some()
        || r.turn_id.is_some()
        || r.review_version.is_some()
    {
        return Err("denied".into());
    }
    let text = r.text.as_deref().ok_or("missing text")?;
    if text.trim().is_empty() || sha256_hex(text.as_bytes()) != r.digest {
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
    tx.execute("INSERT INTO delivery_inbox(source_key,bot_id,delivery_id,grant_id,session_id,digest,seq,target_version,op) VALUES(?,?,?,?,?,?,?,?,?)",params![key,r.bot_id,r.delivery_id,r.grant_id,r.session_id,r.digest,event.seq,r.target_version,r.op])?;
    let receipt = lookup(&tx, key, r)?;
    tx.commit()?;
    notify(&event);
    Ok(receipt)
}

// Claim once at the execution boundary. A crash before user_message must
// never turn the restored queue entry into a second execution.
pub fn claim(state: &Path, session: &str, seq: i64, turn: &str, from: &str) -> Result<()> {
    let mut db = open_state(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed=tx.execute("UPDATE delivery_inbox SET status='running',turn_id=? WHERE session_id=? AND seq=? AND status='queued' AND op IN ('send','followup')
        AND 'remote:'||source_key||':'||bot_id=? AND grant_id IN (SELECT grant_id FROM delivery_grants g WHERE NOT revoked AND g.target_version=delivery_inbox.target_version
        AND g.source_key=delivery_inbox.source_key AND g.bot_id=delivery_inbox.bot_id AND g.session_id=delivery_inbox.session_id
        AND EXISTS(SELECT 1 FROM json_each(g.scopes) WHERE value='send'))
        AND EXISTS(SELECT 1 FROM sessions WHERE id=? AND archived_at IS NULL AND bot_instructions IS NULL)",params![turn,session,seq,from,session])?;
    if changed != 1 {
        return Err("delivery revoked or already claimed".into());
    }
    tx.execute("UPDATE events SET payload=json_set(payload,'$.paused',json('true')) WHERE session_id=? AND seq=? AND kind='inbox_queued'",params![session,seq])?;
    tx.commit()?;
    Ok(())
}

// A steer can already be in the agent's deferred batch when its grant is revoked.
// Serialize the final claim with revoke and redirect at the database boundary.
pub fn claim_steer(
    db: &Connection,
    session: &str,
    turn: &str,
    seq: i64,
    sender: &str,
) -> Result<bool> {
    Ok(db.execute(
        "UPDATE delivery_inbox AS i SET status='finished'
         WHERE session_id=?1 AND turn_id=?2 AND seq=?3 AND op='steer' AND status='queued'
           AND 'remote:'||source_key||':'||bot_id=?4
           AND EXISTS (SELECT 1 FROM delivery_grants g WHERE g.grant_id=i.grant_id
             AND g.source_key=i.source_key AND g.bot_id=i.bot_id AND g.session_id=i.session_id
             AND NOT g.revoked AND g.target_version=i.target_version
             AND EXISTS(SELECT 1 FROM json_each(g.scopes) WHERE value='steer'))
           AND EXISTS (SELECT 1 FROM sessions WHERE id=?1 AND archived_at IS NULL)",
        params![session, turn, seq, sender],
    )? == 1)
}

pub fn revoke(db: &mut Connection, grant: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute(
        "UPDATE delivery_grants SET revoked=1 WHERE grant_id=?1 OR parent_grant=?1",
        [grant],
    )? == 0
    {
        return Err("unknown grant".into());
    }
    tx.execute("UPDATE events SET payload=json_set(payload,'$.paused',json('true')) WHERE (session_id,seq) IN (SELECT session_id,seq FROM delivery_inbox WHERE grant_id IN (SELECT grant_id FROM delivery_grants WHERE grant_id=?1 OR parent_grant=?1) AND status='queued')",[grant])?;
    tx.execute(
        "UPDATE delivery_inbox SET status='revoked' WHERE grant_id IN (SELECT grant_id FROM delivery_grants WHERE grant_id=?1 OR parent_grant=?1) AND status='queued'",
        [grant],
    )?;
    tx.commit()?;
    Ok(())
}

// Control messages share the same source-scoped delivery IDs as queued work.
pub fn record(db: &Connection, key: &str, r: &Request, reply: &Value) -> Result<()> {
    db.execute("INSERT INTO delivery_inbox(source_key,bot_id,delivery_id,grant_id,session_id,digest,seq,target_version,op,parent_id,requested_turn,status,result,turn_id,review_version) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![key,r.bot_id,r.delivery_id,r.grant_id,r.session_id,r.digest,reply["seq"].as_i64().unwrap_or(0),r.target_version,r.op,r.parent_id,r.turn_id,reply["status"].as_str(),reply.to_string(),reply["turn_id"].as_str(),r.review_version])?;
    Ok(())
}

pub fn create_chat(
    db: &rusqlite::Transaction<'_>,
    key: &str,
    r: &Request,
    name: Option<String>,
) -> Result<Value> {
    let session = new_id();
    let grant = new_id();
    db.execute("INSERT INTO snapshots(id,session_id,body) SELECT ?1,?1,p.body FROM snapshots p JOIN sessions s ON s.snapshot_id=p.id WHERE s.id=?2",params![session,r.session_id])?;
    if db.execute("INSERT INTO sessions(id,workspace,project,config,snapshot_id,name,manual_name) SELECT ?1,workspace,project,config,?1,?2,0 FROM sessions WHERE id=?3 AND EXISTS(SELECT 1 FROM snapshots WHERE id=?1)",params![session,name,r.session_id])?!=1{return Err("missing template snapshot".into())}
    // A Chat's mode and sandbox overrides live in events, outside sessions.config.
    // Preserve both, without copying conversation, decisions or approvals.
    for kind in ["mode_changed", "sandbox_changed"] {
        let payload:Option<String>=db.query_row("SELECT payload FROM events WHERE session_id=? AND kind=? ORDER BY seq DESC LIMIT 1",params![r.session_id,kind],|row|row.get(0)).optional()?;
        if let Some(raw) = payload {
            insert_event_db(db, &session, "", kind, &serde_json::from_str(&raw)?)?;
        }
    }
    // A created Chat never becomes another creation authority.
    db.execute("INSERT INTO delivery_grants(grant_id,source_key,bot_id,session_id,parent_grant) VALUES(?,?,?,?,?)",params![grant,key,r.bot_id,session,r.grant_id])?;
    Ok(
        json!({"status":"finished","session_id":session,"child_grant_id":grant,"scopes":["send"],"target_version":r.target_version}),
    )
}

pub fn parent_receipt(db: &Connection, key: &str, r: &Request) -> Result<Value> {
    let mut parent = r.clone();
    parent.delivery_id = r.parent_id.clone().ok_or("denied")?;
    parent.parent_id = None;
    parent.turn_id = None;
    parent.review_version = None;
    let Some((op,digest,version))=db.query_row("SELECT op,digest,target_version FROM delivery_inbox WHERE source_key=? AND bot_id=? AND delivery_id=? AND grant_id=? AND session_id=? AND op IN ('send','followup')",params![key,r.bot_id,parent.delivery_id,r.grant_id,r.session_id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()? else{return Err("denied".into())};
    parent.op = op;
    parent.digest = digest;
    parent.target_version = version;
    lookup(db, key, &parent)
}

pub fn reviews(db: &Connection, r: &Request, turn: &str) -> Result<Vec<Value>> {
    let mut stmt=db.prepare("SELECT payload FROM events WHERE session_id=? AND turn_id=? AND kind='review_added' ORDER BY seq")?;
    let mut notes = vec![];
    for row in stmt.query_map(params![r.session_id, turn], |row| row.get::<_, String>(0))? {
        let note: Value = serde_json::from_str(&row?)?;
        notes.push(json!({"text":note["note"],"review_version":note["version"],"actor":note["actor"],"turn_id":turn,"delivery_id":note["delivery_id"],"parent_id":r.parent_id}));
    }
    Ok(notes)
}

pub fn steer_order() -> std::sync::MutexGuard<'static, ()> {
    ORDER.lock().unwrap()
}
