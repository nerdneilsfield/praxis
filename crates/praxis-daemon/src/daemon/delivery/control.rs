use super::*;
use crate::daemon::{self, InboxMessage};

pub(super) fn answer(svc: &Service, key: &str, r: &store::Request) -> Result<Value> {
    let id = &r.session_id;
    let text = r.text.as_deref().ok_or("denied")?;
    if crate::sha256_hex(text.as_bytes()) != r.digest
        || (matches!(r.op.as_str(), "steer" | "review") && text.trim().is_empty())
        || r.depth == 0
        || svc
            .agents()
            .max_wake_depth
            .is_some_and(|limit| r.depth > limit)
    {
        return Err("denied".into());
    }
    let slot = daemon::slot(&svc.registry, &svc.state, id)?;
    let _life = svc.lifecycle.lock().unwrap();
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if guard.undoing
        || svc.stopping.load(Ordering::Relaxed)
        || history::worktree_removed(&svc.state, id)?
    {
        return Err("session unavailable".into());
    }
    let _order = (r.op == "steer").then(store::steer_order);
    let mut db = history::open_state(&svc.state)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let receipt = store::lookup(&tx, key, r)?;
    if receipt["status"] != "missing" {
        return Ok(receipt);
    }
    let version = &receipt["target_version"];
    let mut reply = json!({"status":"finished","session_id":id,"target_version":version});
    let active = guard.active.clone();
    let mut event = None;
    let scopes: Value = tx.query_row(
        "SELECT scopes FROM delivery_grants WHERE grant_id=?",
        [&r.grant_id],
        |row| parse_json(row, 0),
    )?;
    let permitted = |scope: &str| {
        scopes
            .as_array()
            .is_some_and(|items| items.iter().any(|v| v == scope))
    };
    match r.op.as_str() {
        "discover" => {
            reply["scopes"] = scopes.clone();
            reply["working"] = json!(guard.working);
            reply["turn_id"] = Value::Null;
            if permitted("steer") || permitted("stop") {
                reply["turn_id"] = json!(active.as_ref().map(|t| &t.id));
            }
            return Ok(reply);
        }
        "status" | "result" | "review" => {
            let delivery = store::parent_receipt(&tx, key, r)?;
            reply["turn_id"] = delivery["turn_id"].clone();
            if let Some(turn) = delivery["turn_id"].as_str().filter(|_| permitted("review")) {
                let current = history::review::current(&tx, id, turn)?;
                reply["review_version"] = json!(current);
                if r.op == "result" {
                    reply["evidence"] = evidence(&tx, id, turn, current)?;
                }
                if r.op == "review"
                    && current.is_some()
                    && current == r.review_version
                    && version == r.target_version
                    && delivery["version"] == r.target_version
                {
                    let payload = json!({"actor":{"role":"remote_bot","source_key":key,"bot_id":r.bot_id},"version":current,"note":text.trim(),"delivery_id":r.delivery_id,"parent_id":r.parent_id,"grant_id":r.grant_id});
                    let e = history::insert_event_db(&tx, id, turn, "review_added", &payload)?;
                    reply["seq"] = json!(e.seq);
                    event = Some(e);
                }
                reply["reviews"] = json!(store::reviews(&tx, r, turn)?);
            }
            if r.op != "review" {
                reply["delivery"] = delivery;
                return Ok(reply);
            }
            if event.is_none() {
                reply["status"] = json!("stale")
            }
        }
        _ if version != r.target_version => reply["status"] = json!("stale"),
        "create" => reply = store::create_chat(&tx, key, r, crate::nickname::allocate(&tx, None)?)?,
        "steer" | "stop" => {
            let target = active
                .as_ref()
                .filter(|t| Some(&t.id) == r.turn_id.as_ref() && !t.cancellation.is_cancelled());
            reply["turn_id"] = json!(r.turn_id);
            if let Some(turn) = target {
                if r.op == "stop" {
                    // Persist the claim before signalling. Never replay an ambiguous cancellation.
                    reply["status"] = json!("unknown");
                    store::record(&tx, key, r, &reply)?;
                    tx.commit()?;
                    if turn.cancellation.cancel() {
                        turn.accepting_steer.store(false, Ordering::Release);
                        daemon::notify_decisions(&guard);
                        drop(guard);
                        let _ = history::clear_notifies_for_turn(&svc.state, id, &turn.id);
                        reply["status"] = json!("finished");
                        reply["cancel_requested"] = json!(true);
                    } else {
                        reply["status"] = json!("stale")
                    }
                    db.execute("UPDATE delivery_inbox SET status=?,result=? WHERE source_key=? AND bot_id=? AND delivery_id=?",params![reply["status"].as_str(),reply.to_string(),key,r.bot_id,r.delivery_id])?;
                    return Ok(reply);
                }
                if !turn.steerable.load(Ordering::Acquire)
                    || !turn.accepting_steer.load(Ordering::Acquire)
                    || guard.user_paused
                    || guard.decision_summary.is_some()
                {
                    reply["status"] = json!("blocked")
                } else {
                    let payload = json!({"text":text,"from":format!("remote:{key}:{}",r.bot_id),"depth":r.depth,"target_turn":turn.id,"delivery_id":r.delivery_id,"grant_id":r.grant_id,"target_version":r.target_version});
                    let e = history::insert_event_db(&tx, id, &turn.id, "inbox_steered", &payload)?;
                    reply["seq"] = json!(e.seq);
                    reply["status"] = json!("queued");
                    event = Some(e);
                }
            } else {
                reply["status"] = json!("stale")
            }
        }
        _ => return Err("denied".into()),
    }
    store::record(&tx, key, r, &reply)?;

    tx.commit()?;
    if let Some(e) = event {
        daemon::notify_watchers(id, &slot.workspace, &slot.project, &svc.watchers, &e);
        daemon::send_event(&mut guard, &e);
        if r.op == "steer" {
            guard.push_steer(InboxMessage {
                seq: e.seq,
                text: text.into(),
                images: vec![],
                origin: None,
                from: e.payload["from"].as_str().map(str::to_owned),
                from_name: None,
                depth: r.depth,
                how: "steer".into(),
                todo: None,
                mode: None,
                sandbox: None,
            });
        }
    }
    Ok(reply)
}

// Read only the snapshot and completed calls of the authorized delivery's turn.
// Keep tool output separate from the model's terminal answer.
fn evidence(db: &Connection, session: &str, turn: &str, version: Option<i64>) -> Result<Value> {
    let files = db
        .query_row(
            "SELECT json_extract(payload,'$.files') FROM events
         WHERE session_id=? AND turn_id=? AND seq=? AND kind='workspace_changed'
           AND length(CAST(payload AS BLOB)) <= 2097152",
            params![session, turn, version],
            |row| parse_json(row, 0),
        )
        .optional()?
        .unwrap_or(Value::Null);
    let mut stmt = db.prepare(
        "SELECT seq,substr(payload->>'call_id',1,256),substr(payload->>'output',1,4096),
                length(payload->>'output')>4096,substr(payload->>'error',1,512),payload->>'timed_out',payload->>'exit_code'
         FROM events WHERE session_id=? AND turn_id=? AND kind='execution_finished'
         ORDER BY seq DESC LIMIT 17",
    )?;
    let mut calls = stmt
        .query_map(params![session, turn], |row| {
            Ok(json!({
                "seq":row.get::<_,i64>(0)?, "call_id":row.get::<_,Option<String>>(1)?,
                "output":row.get::<_,Option<String>>(2)?, "truncated":row.get::<_,Option<bool>>(3)?,
                "error":row.get::<_,Option<String>>(4)?, "timed_out":row.get::<_,Option<bool>>(5)?,
                "exit_code":row.get::<_,Option<i64>>(6)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let truncated = calls.len() > 16;
    calls.truncate(16);
    Ok(
        json!({"turn_id":turn,"review_version":version,"diff_available":files.is_array(),"files":files,
        "tool_results_available":!calls.is_empty(),"tool_results":calls,"tool_results_truncated":truncated}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::SessionConfig,
        daemon::{Turn, test_service},
        history::History,
    };

    #[test]
    fn scoped_controls_share_review_history_and_fence_replays() -> Result<()> {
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
        let key = B64.encode([7u8; 32]);
        let grant = |scopes: Value| {
            manage(
                &svc,
                json!({"op":"grant","source_key":key,"bot_id":"b","session_id":id,"scopes":scopes}),
            )
        };
        let basic = grant(json!(["send"]))?;
        let full = grant(json!(["send", "create", "stop", "steer", "review"]))?;
        let request = |op: &str, text: &str| store::Request {
            op: op.into(),
            grant_id: full["grant_id"].as_str().unwrap().into(),
            bot_id: "b".into(),
            session_id: id.clone(),
            delivery_id: op.into(),
            text: Some(text.into()),
            digest: crate::sha256_hex(text.as_bytes()),
            depth: 1,
            target_version: 0,
            turn_id: None,
            parent_id: None,
            review_version: None,
        };
        let run = |r: &store::Request| wire::answer(&svc, &key, r);
        let create = request("create", "");
        let mut denied = create.clone();
        denied.grant_id = basic["grant_id"].as_str().unwrap().into();
        assert!(run(&denied).is_err());
        history::publish(
            &state,
            &id,
            "",
            "mode_changed",
            &json!({"mode":"plan"}),
            |_| {},
        )?;
        let child = run(&create)?;
        assert_eq!(
            history::session_mode(&state, child["session_id"].as_str().unwrap())?,
            crate::mode::Mode::Plan
        );
        assert_eq!(run(&create)?, child);
        assert_ne!(child["session_id"], id);
        denied.session_id = child["session_id"].as_str().unwrap().into();
        denied.grant_id = child["child_grant_id"].as_str().unwrap().into();
        assert!(run(&denied).is_err());
        let turn = Turn::new("t".into(), true, 0);
        let slot = daemon::slot(&svc.registry, &state, &id)?;
        {
            let mut guard = slot.entry.lock().unwrap();
            guard.active = Some(turn.clone());
            guard.working = true;
        }
        let mut steer = request("steer", "check logs");
        steer.turn_id = Some("t".into());
        let accepted = run(&steer)?;
        assert_eq!(run(&steer)?, accepted);
        assert_eq!(slot.entry.lock().unwrap().steers.len(), 1);
        steer.turn_id = Some("other".into());
        assert_eq!(run(&steer)?["status"], "conflict");
        let mut stop = request("stop", "");
        stop.turn_id = Some("old".into());
        assert_eq!(run(&stop)?["status"], "stale");
        assert!(!turn.cancellation.is_cancelled());
        stop.delivery_id = "cancel".into();
        stop.turn_id = Some("t".into());
        assert_eq!(run(&stop)?["cancel_requested"], true);
        assert!(turn.cancellation.is_cancelled());
        let task = request("followup", "check");
        let seq = store::receive(&state, &key, &task, |_| {})?["seq"]
            .as_i64()
            .unwrap();
        store::claim(&state, &id, seq, "task-turn", &format!("remote:{key}:b"))?;
        db.execute("INSERT INTO workspace_files(session_id,turn_id,side,path,mode,size,data) VALUES(?,'task-turn','after','f',420,0,x'')",[&id])?;
        let snapshot = history::publish(
            &state,
            &id,
            "task-turn",
            "workspace_changed",
            &json!({"files":[{"path":"f","diff":"+test"}]}),
            |_| {},
        )?;
        let mut result = request("result", "");
        result.parent_id = Some(task.delivery_id.clone());
        history::publish(
            &state,
            &id,
            "task-turn",
            "execution_finished",
            &json!({"call_id":"check","output":"done","exit_code":0}),
            |_| {},
        )?;
        let receipt = run(&result)?;
        assert_eq!(receipt["review_version"], snapshot.seq);
        assert_eq!(receipt["evidence"]["files"][0]["diff"], "+test");
        assert_eq!(receipt["evidence"]["tool_results"][0]["output"], "done");
        let mut review = request("review", "fix this");
        review.parent_id = result.parent_id.clone();
        review.review_version = Some(snapshot.seq);
        let first = run(&review)?;
        assert_eq!(run(&review)?, first);
        assert_eq!(run(&result)?["reviews"].as_array().unwrap().len(), 1);
        history::publish(
            &state,
            &id,
            "task-turn",
            "workspace_changed",
            &json!({"files":[{"path":"f","diff":"+test"}]}),
            |_| {},
        )?;
        review.delivery_id = "late".into();
        assert_eq!(run(&review)?["status"], "stale");
        manage(&svc, json!({"op":"revoke","grant_id":full["grant_id"]}))?;
        denied.op = "discover".into();
        assert!(run(&denied).is_err());
        assert!(run(&result).is_err());
        Ok(())
    }
}
