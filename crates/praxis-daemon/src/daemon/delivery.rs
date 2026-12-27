//! Dedicated Bot-to-Chat delegation. Only the host can configure routes.
mod control;
mod wire;
use super::{Service, queue};
use crate::{
    Result,
    history::{self, delivery as store},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{path::Path, sync::atomic::Ordering, time::Duration};

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing {name}").into())
}
fn parse_json(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Value> {
    let text: Option<String> = row.get(idx)?;
    serde_json::from_str(text.as_deref().unwrap_or("null")).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn public(v: &Value, name: &str) -> Result<String> {
    let key = field(v, name)?;
    if B64.decode(key)?.len() != 32 {
        return Err("invalid public key".into());
    }
    Ok(key.to_owned())
}
fn identity(db: &Connection, bot: &str) -> Result<(String, Vec<u8>)> {
    let read = || {
        db.query_row(
            "SELECT public,private FROM delivery_keys WHERE principal=?",
            [bot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    };
    if let Some(pair) = read().optional()? {
        return Ok(pair);
    }
    let pair = wire::builder()?.generate_keypair()?;
    db.execute(
        "INSERT OR IGNORE INTO delivery_keys VALUES(?,?,?)",
        params![bot, pair.private, B64.encode(pair.public)],
    )?;
    Ok(read()?)
}

pub(crate) fn manage(svc: &Service, p: Value) -> Result<Value> {
    let mut db = history::open_state(&svc.state)?;
    match field(&p, "op")? {
        "identity" => {
            let bot = if p.get("bot_id").is_some() {
                let bot = field(&p, "bot_id")?;
                store::require_bot(&db, bot)?;
                bot
            } else {
                ""
            };
            Ok(json!({"public_key":identity(&db,bot)?.0}))
        }
        "grant" => {
            let id = history::new_id();
            let target = field(&p, "session_id")?;
            let scopes = p.get("scopes").cloned().unwrap_or_else(|| json!(["send"]));
            let items = scopes.as_array().ok_or("invalid scopes")?;
            if items.is_empty()
                || items.iter().any(|v| {
                    !matches!(
                        v.as_str(),
                        Some("send" | "steer" | "stop" | "create" | "review")
                    )
                })
                || (items.iter().any(|v| v == "create" || v == "review")
                    && !items.iter().any(|v| v == "send"))
            {
                return Err("invalid scopes (create and review require send)".into());
            }
            if db.execute(
                "INSERT INTO delivery_grants(grant_id,source_key,bot_id,session_id,scopes)
                SELECT ?,?,?,id,? FROM sessions
                WHERE id=? AND archived_at IS NULL AND bot_instructions IS NULL AND parent_session IS NULL
                AND (backend='native' OR NOT EXISTS(SELECT 1 FROM json_each(?4) WHERE value='create'))
                AND NOT EXISTS(SELECT 1 FROM session_forks WHERE child=sessions.id)",
                params![id,public(&p,"source_key")?,field(&p,"bot_id")?,scopes.to_string(),target],
            )? == 0 {
                return Err("active Chat required (create requires a native Chat)".into());
            }
            Ok(json!({"grant_id":id,"scopes":scopes}))
        }
        "revoke" => {
            let grant = field(&p, "grant_id")?;
            store::revoke(&mut db, grant)?;
            // Claims are already fenced by the database. Remove queued copies
            // from every created child under its own session lock.
            let mut stmt=db.prepare("SELECT session_id,seq,op='steer' FROM delivery_inbox WHERE status='revoked' AND grant_id IN (SELECT grant_id FROM delivery_grants WHERE grant_id=?1 OR parent_grant=?1)")?;
            let revoked = stmt
                .query_map([grant], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, seq, steer) in revoked {
                let slot = if steer {
                    Some(super::slot(&svc.registry, &svc.state, &id)?)
                } else {
                    svc.registry.lock().unwrap().get(&id).cloned()
                };
                if let Some(s) = slot {
                    let _events = s.event_lock.lock().unwrap();
                    let mut entry = s.entry.lock().unwrap();
                    entry.forget(seq);
                    if steer {
                        // A drained steer still needs a durable dismissal. Its claim is fenced.
                        entry.delivering.remove(&seq);
                        if history::pending_inbox(&svc.state, &id)?
                            .iter()
                            .any(|m| m.seq == seq)
                        {
                            super::abandon(svc, &s, &mut entry, seq, None, None)?;
                        }
                    }
                }
            }
            Ok(json!({"status":"revoked"}))
        }
        "grants" => {
            let mut stmt = db.prepare(
                "SELECT grant_id,source_key,bot_id,session_id,revoked,scopes,parent_grant FROM delivery_grants",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(json!({
                    "grant_id":r.get::<_,String>(0)?,"source_key":r.get::<_,String>(1)?,"bot_id":r.get::<_,String>(2)?,"session_id":r.get::<_,String>(3)?,"revoked":r.get::<_,bool>(4)?,"scopes":parse_json(r,5)?,"parent_grant":r.get::<_,Option<String>>(6)?
                }))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"grants":rows}))
        }
        "bind" => {
            let bot = field(&p, "bot_id")?;
            store::require_bot(&db, bot)?;
            let grant = field(&p, "grant_id")?;
            if db.execute(
                "INSERT INTO delivery_targets(grant_id,bot_id,target_key,session_id,address) VALUES(?,?,?,?,?)
                ON CONFLICT(grant_id) DO UPDATE SET address=excluded.address
                WHERE bot_id=excluded.bot_id AND session_id=excluded.session_id AND target_key=excluded.target_key",
                params![grant,bot,public(&p,"target_key")?,field(&p,"session_id")?,field(&p,"address")?],
            )? == 0 {
                return Err("grant binding conflict".into());
            }
            Ok(json!({"grant_id":grant}))
        }
        "send" | "list" | "get" | "followup" | "discover" | "status" | "result" | "review"
        | "steer" | "stop" | "create" => operation(&svc.state, field(&p, "bot_id")?, &p),
        _ => Err("unknown delegation operation".into()),
    }
}

/// The interpreter's authenticated host channel selects the session.
pub(crate) fn bot_op(history: &history::History, p: &Value) -> Result<Value> {
    operation(&history.state, &history.session, p)
}

fn operation(state: &Path, caller: &str, p: &Value) -> Result<Value> {
    let db = history::open_state(state)?;
    store::require_bot(&db, caller)?;
    let op = field(p, "op")?;
    if !matches!(op, "get" | "list") {
        let grant = field(p, "grant_id")?;
        let text = match op {
            "send" | "followup" | "review" | "steer" => field(p, "text")?,
            "create" | "discover" | "status" | "result" | "stop" => "",
            _ => return Err("unsupported delivery operation".into()),
        };
        let parent_id = if matches!(op, "status" | "result" | "review") {
            Some(field(p, "parent_id")?.to_owned())
        } else {
            None
        };
        let turn_id = if matches!(op, "steer" | "stop") {
            Some(field(p, "turn_id")?.to_owned())
        } else {
            None
        };
        let id = field(p, "delivery_id")?;
        let depth = history::turn_depth(state, caller)?.saturating_add(1);
        let (session_id, target_version) = db.query_row(
            "SELECT session_id,target_version FROM delivery_targets WHERE bot_id=? AND grant_id=?",
            params![caller, grant],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let request = store::Request {
            review_version: if op == "review" {
                Some(
                    p["review_version"]
                        .as_i64()
                        .ok_or("missing review_version")?,
                )
            } else {
                None
            },
            op: op.into(),
            parent_id,
            turn_id,
            bot_id: caller.into(),
            grant_id: grant.into(),
            session_id,
            target_version,
            delivery_id: id.into(),
            depth,
            text: Some(text.into()),
            digest: crate::sha256_hex(text.as_bytes()),
        };
        if serde_json::to_vec(&request)?.len() > wire::LIMIT {
            return Err("oversized delivery".into());
        }
        if db.execute(
            "INSERT INTO delivery_outbox(bot_id,delivery_id,grant_id,text,depth,target_version,op,parent_id,requested_turn,review_version)
                VALUES(?,?,?,?,?,?,?,?,?,?)
                ON CONFLICT(bot_id,delivery_id) DO UPDATE SET text=excluded.text
                WHERE grant_id=excluded.grant_id AND text=excluded.text AND op=excluded.op AND parent_id IS excluded.parent_id AND requested_turn IS excluded.requested_turn AND review_version IS excluded.review_version",
            params![caller, id, grant, text, depth, target_version,op,request.parent_id,request.turn_id,request.review_version],
        )? == 0
        {
            return Err("unknown target or conflicting delivery".into());
        }
    }
    let id = match op {
        "list" => None,
        _ => Some(field(p, "delivery_id")?),
    };
    let mut stmt = db.prepare(
        "SELECT delivery_id,grant_id,status,receipt,op,parent_id,requested_turn FROM delivery_outbox
         WHERE bot_id=?1 AND (?2 IS NULL OR delivery_id=?2) ORDER BY rowid DESC",
    )?;
    let mut rows = Vec::new();
    let mut cursor = stmt.query(params![caller, id])?;
    while let Some(row) = cursor.next()? {
        let receipt = row
            .get::<_, Option<String>>(3)?
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?;
        rows.push(json!({"delivery_id":row.get::<_,String>(0)?,"grant_id":row.get::<_,String>(1)?,"status":row.get::<_,String>(2)?,"receipt":receipt,"op":row.get::<_,String>(4)?,"parent_id":row.get::<_,Option<String>>(5)?,"turn_id":row.get::<_,Option<String>>(6)?}));
    }
    if id.is_some() {
        return rows.pop().ok_or_else(|| "unknown delivery".into());
    }
    let mut stmt = db.prepare(
        "SELECT grant_id,target_key,session_id,target_version,scopes FROM delivery_targets WHERE bot_id=?",
    )?;
    let targets = stmt.query_map([caller], |r| {
        Ok(json!({
            "grant_id":r.get::<_,String>(0)?,"target_key":r.get::<_,String>(1)?,"session_id":r.get::<_,String>(2)?,"target_version":r.get::<_,i64>(3)?,"scopes":parse_json(r,4)?
        }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"targets":targets,"deliveries":rows}))
}

struct Pending {
    request: store::Request,
    address: String,
    target: String,
    text: String,
    confirmed: bool,
}
fn pending(state: &Path, target: &str) -> Result<Vec<Pending>> {
    let db = history::open_state(state)?;
    let mut stmt = db.prepare("SELECT o.bot_id,o.delivery_id,o.grant_id,t.session_id,o.text,o.depth,t.address,t.target_key,o.status,o.target_version,o.op,o.parent_id,o.requested_turn,o.review_version
        FROM delivery_outbox o JOIN delivery_targets t USING(grant_id,bot_id) JOIN sessions s ON s.id=o.bot_id
        WHERE t.target_key=? AND o.status IN ('unconfirmed','queued','running','waiting','retained') AND s.bot_instructions IS NOT NULL AND NOT s.workspace_bot AND s.archived_at IS NULL")?;
    Ok(stmt
        .query_map([target], |r| {
            let text: String = r.get(4)?;
            Ok(Pending {
                request: store::Request {
                    bot_id: r.get(0)?,
                    delivery_id: r.get(1)?,
                    grant_id: r.get(2)?,
                    session_id: r.get(3)?,
                    text: None,
                    digest: crate::sha256_hex(text.as_bytes()),
                    depth: r.get(5)?,
                    target_version: r.get(9)?,
                    op: r.get(10)?,
                    parent_id: r.get(11)?,
                    turn_id: r.get(12)?,
                    review_version: r.get(13)?,
                },
                text,
                address: r.get(6)?,
                target: r.get(7)?,
                confirmed: r.get::<_, String>(8)? != "unconfirmed",
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}
async fn reconcile(state: &Path, mut p: Pending) -> Result<()> {
    let r = &mut p.request;
    let private = {
        let db = history::open_state(state)?;
        identity(&db, &r.bot_id)?.1
    };
    let mut reply = wire::exchange(&p.address, &private, &p.target, r).await?;
    if reply["status"] == "missing" {
        if p.confirmed {
            reply = json!({"status":"unknown"})
        } else {
            {
                let db = history::open_state(state)?;
                store::require_bot(&db, &r.bot_id)?;
            }
            r.text = Some(p.text);
            reply = if serde_json::to_vec(r)?.len() > wire::LIMIT {
                json!({"status":"oversized"})
            } else {
                wire::exchange(&p.address, &private, &p.target, r).await?
            };
        }
    }
    let mut status = field(&reply, "status")?;
    if status != "unavailable" {
        let mut db = history::open_state(state)?;
        let tx = db.transaction()?;
        if let Some(version) = reply["target_version"].as_i64() {
            tx.execute("UPDATE delivery_targets SET target_version=max(target_version,?) WHERE grant_id=? AND bot_id=?",params![version,r.grant_id,r.bot_id])?;
        }
        if r.op == "discover" && status == "finished" {
            tx.execute(
                "UPDATE delivery_targets SET scopes=? WHERE grant_id=? AND bot_id=?",
                params![reply["scopes"].to_string(), r.grant_id, r.bot_id],
            )?;
        }
        if r.op == "create" && status == "finished" {
            // A lost create receipt may arrive after a manual binding. Only
            // acknowledge the child if that binding names the same peer and Chat.
            if tx.execute(
                "INSERT INTO delivery_targets(grant_id,bot_id,target_key,session_id,address,scopes)
                 SELECT ?,bot_id,target_key,?,address,? FROM delivery_targets WHERE grant_id=? AND bot_id=?
                 ON CONFLICT(grant_id) DO UPDATE SET scopes=excluded.scopes
                 WHERE bot_id=excluded.bot_id AND target_key=excluded.target_key AND session_id=excluded.session_id",
                params![field(&reply,"child_grant_id")?,field(&reply,"session_id")?,reply["scopes"].to_string(),r.grant_id,r.bot_id],
            )? == 0 {
                status = "conflict";
            }
        }
        tx.execute(
            "UPDATE delivery_outbox SET status=?,receipt=? WHERE bot_id=? AND delivery_id=?",
            params![status, reply.to_string(), r.bot_id, r.delivery_id],
        )?;
        tx.commit()?;
    }
    Ok(())
}
fn wake(svc: &Service) -> Result<()> {
    let ids = {
        let db = history::open_state(&svc.state)?;
        let mut stmt = db.prepare("SELECT DISTINCT i.session_id FROM delivery_inbox i JOIN events e ON e.session_id=i.session_id AND e.seq=i.seq WHERE i.status='queued' AND i.op IN ('send','followup') AND NOT coalesce(e.payload->>'paused',0)")?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in ids {
        if let Err(err) = queue::queue_control(svc, &id, None, queue::QueueAction::WakeDelivery) {
            tracing::debug!(%err,"delivery wake deferred");
        }
    }
    Ok(())
}

pub(super) fn start(svc: &Service, rt: &tokio::runtime::Runtime) -> Result<()> {
    if let Ok(address) = std::env::var("PRAXIS_DELIVERY_LISTEN") {
        let listener = rt.block_on(tokio::net::TcpListener::bind(address))?;
        let db = history::open_state(&svc.state)?;
        let private = identity(&db, "")?.1;
        let svc = svc.clone();
        rt.spawn(async move {
            let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(32));
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(permit) = slots.clone().try_acquire_owned() else {
                    continue;
                };
                let svc = svc.clone();
                let private = private.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = tokio::time::timeout(
                        Duration::from_secs(20),
                        wire::handle(stream, svc, &private),
                    )
                    .await;
                });
            }
        });
    }
    rt.spawn(outbound(svc.clone()));
    let svc = svc.clone();
    rt.spawn(async move {
        while !svc.stopping.load(Ordering::Relaxed) {
            let local = svc.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(err) = wake(&local) {
                    tracing::warn!(%err,"delivery queue scan failed");
                }
            })
            .await;
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    Ok(())
}

fn destinations(state: &Path) -> Result<Vec<String>> {
    let db = history::open_state(state)?;
    let mut stmt=db.prepare("SELECT DISTINCT t.target_key FROM delivery_targets t JOIN delivery_outbox o USING(grant_id,bot_id)
        WHERE o.status IN ('unconfirmed','queued','running','waiting','retained')")?;
    Ok(stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

// A stalled peer occupies one worker. Its retry delay never gates another
// peer's receipts or the receiver's local queue.
async fn outbound(svc: Service) {
    let mut workers = std::collections::HashMap::<String, tokio::task::JoinHandle<()>>::new();
    while !svc.stopping.load(Ordering::Relaxed) {
        workers.retain(|_, worker| !worker.is_finished());
        let peers = destinations(&svc.state).unwrap_or_else(|err| {
            tracing::warn!(%err,"delivery outbox scan failed");
            Vec::new()
        });
        for peer in peers {
            if workers.contains_key(&peer) {
                continue;
            }
            let state = svc.state.clone();
            workers.insert(
                peer.clone(),
                tokio::spawn(async move {
                    let items = pending(&state, &peer).unwrap_or_else(|err| {
                        tracing::warn!(%err,"delivery target scan failed");
                        Vec::new()
                    });
                    let mut failed = std::collections::HashSet::new();
                    for item in items {
                        if failed.contains(&item.address) {
                            continue;
                        }
                        let address = item.address.clone();
                        match tokio::time::timeout(Duration::from_secs(15), reconcile(&state, item))
                            .await
                        {
                            Ok(Ok(())) => {}
                            Ok(Err(err)) => {
                                tracing::debug!(%err,"delivery retry deferred");
                                failed.insert(address);
                            }
                            Err(_) => {
                                failed.insert(address);
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }),
            );
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::SessionConfig, daemon::test_service, history::History};
    use tokio::net::TcpListener;

    #[test]
    fn failed_turn_retains_remote_queue_and_prevents_discard() -> Result<()> {
        use crate::daemon::{Turn, close, discard_unused, slot};
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        let chat = History::create(
            root.path(),
            &state,
            &SessionConfig::default(),
            &json!({}),
            None,
        )?;
        let id = chat.session.clone();
        drop(chat);
        let svc = test_service(&state, None);
        let db = history::open_state(&state)?;
        db.execute("INSERT INTO delivery_grants(grant_id,source_key,bot_id,session_id) VALUES('g','k','bot',?)",[&id])?;
        let req = store::Request {
            op: "send".into(),
            review_version: None,
            parent_id: None,
            turn_id: None,
            grant_id: "g".into(),
            bot_id: "bot".into(),
            session_id: id.clone(),
            delivery_id: "one".into(),
            target_version: 0,
            text: Some("task".into()),
            digest: crate::sha256_hex(b"task"),
            depth: 1,
        };
        let s = slot(&svc.registry, &state, &id)?;
        let turn = Turn::new("t1".into(), true, 0);
        {
            let mut entry = s.entry.lock().unwrap();
            entry.working = true;
            entry.active = Some(turn.clone());
        }
        assert_eq!(
            queue::receive_delivery(&svc, "k", &req)?["status"],
            "queued"
        );
        wake(&svc)?;
        assert_eq!(s.entry.lock().unwrap().queue.len(), 1);
        let (next, _) = close(
            &svc,
            &s,
            &turn,
            Err("provider failed".into()),
            None,
            &mut None,
        );
        assert!(next.is_none());
        assert!(s.entry.lock().unwrap().queue.is_empty());
        assert_eq!(store::lookup(&db, "k", &req)?["status"], "retained");
        assert!(!discard_unused(&svc, &id)?);
        store::recover(&state)?;
        assert!(history::pending_inbox_messages(&state, &id)?.is_empty());
        assert_eq!(store::lookup(&db, "k", &req)?["status"], "retained");
        Ok(())
    }

    #[tokio::test]
    async fn two_daemons_recover_a_lost_receipt_over_noise() -> Result<()> {
        let root = tempfile::tempdir()?;
        let a = root.path().join("a");
        let b = root.path().join("b");
        let config = SessionConfig::default();
        let bot = History::create_with_bot(
            root.path(),
            &a,
            &config,
            &json!({}),
            None,
            Some(("coordinator", "coordinate", false)),
        )?;
        let chat = History::create(root.path(), &b, &config, &json!({}), None)?;
        let session = chat.session.clone();
        assert!(bot_op(&chat, &json!({"op":"list","bot_id":bot.session})).is_err());
        assert!(bot_op(&bot, &json!({"op":"grant"})).is_err());
        drop(chat);
        let source = test_service(&a, None);
        let target = test_service(&b, None);
        let sender = manage(&source, json!({"op":"identity","bot_id":bot.session}))?;
        let receiver = manage(&target, json!({"op":"identity"}))?;
        let grant = manage(
            &target,
            json!({"op":"grant","source_key":sender["public_key"],"bot_id":bot.session,"session_id":session,"scopes":["send","create"]}),
        )?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        manage(
            &source,
            json!({"op":"bind","bot_id":bot.session,"grant_id":grant["grant_id"],"session_id":session,"target_key":receiver["public_key"],"address":listener.local_addr()?.to_string()}),
        )?;
        let too_large = bot_op(
            &bot,
            &json!({"op":"send","grant_id":grant["grant_id"],"delivery_id":"large","text":"\"".repeat(wire::LIMIT/2)}),
        );
        assert_eq!(too_large.unwrap_err().to_string(), "oversized delivery");
        assert!(destinations(&a)?.is_empty());
        // A peer accepting TCP but never completing Noise must not hold up B.
        let stalled = TcpListener::bind("127.0.0.1:0").await?;
        manage(
            &source,
            json!({"op":"bind","bot_id":bot.session,"grant_id":"slow","session_id":"offline","target_key":sender["public_key"],"address":stalled.local_addr()?.to_string()}),
        )?;
        for i in 0..16 {
            bot_op(
                &bot,
                &json!({"op":"send","grant_id":"slow","delivery_id":format!("slow-{i}"),"text":"offline"}),
            )?;
        }
        let sent = bot_op(
            &bot,
            &json!({"op":"send","grant_id":grant["grant_id"],"delivery_id":"one","text":"check"}),
        )?;
        assert_eq!(sent["status"], "unconfirmed");
        let (_, private) = identity(&bot.db, &bot.session)?;
        let db = history::open_state(&b)?;
        let (_, server_key) = identity(&db, "")?;
        drop(db);
        let peer = receiver["public_key"].as_str().unwrap();
        let server = async {
            for _ in 0..6 {
                let (stream, _) = listener.accept().await?;
                wire::handle(stream, target.clone(), &server_key).await?;
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        };
        let client = async {
            let mut first = pending(&a, peer)?.pop().unwrap();
            first.request.text = Some(first.text);
            // B committed, but A lost the reply before persisting it.
            wire::exchange(&first.address, &private, &first.target, &first.request).await?;
            let get = json!({"op":"get","delivery_id":"one"});
            let worker = tokio::spawn(outbound(source.clone()));
            let (_blocked, _) = stalled.accept().await?;
            while bot_op(&bot, &get)?["status"] == "unconfirmed" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            worker.abort();
            let queued = bot_op(&bot, &get)?;
            assert_eq!(queued["status"], "queued");
            let messages = history::pending_inbox_messages(&b, &session)?;
            assert_eq!(messages.len(), 1);
            store::claim(
                &b,
                &session,
                messages[0].seq,
                "turn1",
                messages[0].from.as_deref().unwrap(),
            )?;
            history::publish(
                &b,
                &session,
                "turn1",
                "turn_finished",
                &json!({"text":"done"}),
                |_| {},
            )?;
            reconcile(&a, pending(&a, peer)?.pop().unwrap()).await?;
            assert_eq!(bot_op(&bot, &get)?["receipt"]["result"], "done");
            assert!(pending(&a, peer)?.is_empty());
            // The child was created remotely but a conflicting local binding
            // appeared before the source recovered the receipt.
            bot_op(
                &bot,
                &json!({"op":"create","grant_id":grant["grant_id"],"delivery_id":"child"}),
            )?;
            let mut create = pending(&a, peer)?.pop().unwrap();
            create.request.text = Some(create.text);
            let created =
                wire::exchange(&create.address, &private, &create.target, &create.request).await?;
            let child = field(&created, "child_grant_id")?;
            manage(
                &source,
                json!({"op":"bind","bot_id":bot.session,"grant_id":child,"session_id":session,"target_key":peer,"address":create.address}),
            )?;
            reconcile(&a, pending(&a, peer)?.pop().unwrap()).await?;
            let recovered = bot_op(&bot, &json!({"op":"get","delivery_id":"child"}))?;
            assert_eq!(recovered["status"], "conflict");
            assert_eq!(recovered["receipt"], created);
            manage(&target, json!({"op":"revoke","grant_id":grant["grant_id"]}))?;
            first.request.text = None;
            let denied =
                wire::exchange(&first.address, &private, &first.target, &first.request).await?;
            assert_eq!(denied, json!({"status":"denied"}));
            Ok::<(), Box<dyn std::error::Error>>(())
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::try_join!(server, client).map(|_| ())
        })
        .await?
    }
}
