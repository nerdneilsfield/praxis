use super::*;
use crate::rpc::types::SessionPendingResult;

pub(crate) enum QueueAction {
    List,
    WakeDelivery,
    Pause(bool),
    Move(i64, Option<i64>),
    Edit(i64, String),
    Remove(i64),
}

pub(crate) fn queue_control(
    svc: &Service,
    id: &str,
    sender: Option<&str>,
    action: QueueAction,
) -> Result<SessionPendingResult> {
    let slot = slot(&svc.registry, &svc.state, id)?;
    let _life = svc.lifecycle.lock().unwrap();
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if !matches!(action, QueueAction::List) {
        if guard.undoing || svc.stopping.load(Ordering::Relaxed) {
            return Err("session unavailable".into());
        }
        ensure_not_foreground(&svc.state, id, &guard)?;
    }
    let mut pending = history::pending_inbox(&svc.state, id)?;
    let owned = |item: &history::InboxEntry| {
        item.kind == "queue"
            && item.from.as_deref() == sender
            && (sender.is_none() || item.sender_managed)
    };
    match action {
        QueueAction::List => {}
        QueueAction::Pause(_) | QueueAction::WakeDelivery => {
            let wake = matches!(action, QueueAction::WakeDelivery);
            let paused = matches!(action, QueueAction::Pause(true));
            if sender.is_some() {
                return Err("only the user may pause the queue".into());
            }
            if !paused && history::worktree_removed(&svc.state, id)? {
                return Err(format!("session {id} worktree was removed").into());
            }
            if (wake
                && !guard.queue_paused
                && guard
                    .queue
                    .front()
                    .is_some_and(|m| m.from.as_deref().is_some_and(|s| s.starts_with("remote:"))))
                || (!wake && guard.queue_paused != paused)
            {
                let start =
                    if !paused && !guard.working && !guard.user_paused && !guard.queue.is_empty() {
                        (|| -> Result<_> {
                            let config = Config::load_for(
                                Options {
                                    workspace: Some(PathBuf::from(&slot.workspace)),
                                    state_dir: Some(svc.state.clone()),
                                    config: history::stored_config(&svc.state, id)?.config_path,
                                    ..Default::default()
                                },
                                Some(CatalogUse::Turn),
                            )?;
                            let session = Session::resume(&config, id)?;
                            let next = session.next_turn()?;
                            Ok(Some((config, session, next)))
                        })()
                        .map_err(|err| {
                            tracing::warn!(
                                session_id = %id,
                                error = %err,
                                "failed to prepare queued delivery on queue resume"
                            );
                            err
                        })?
                    } else {
                        None
                    };
                if !wake {
                    publish_session_event(
                        svc,
                        &slot,
                        &mut guard,
                        "inbox",
                        "inbox_pause",
                        &json!({"paused":paused}),
                    )?;
                    guard.queue_paused = paused;
                }
                if let Some((config, mut session, next)) = start {
                    while let Some(message) = guard.take_queued() {
                        if message.from.as_deref().is_some_and(|s| s != "auto") {
                            let admitted = match admit_unattended(svc, &slot, &mut guard) {
                                Ok(admitted) => admitted,
                                Err(err) => {
                                    tracing::warn!(
                                        session_id = %id,
                                        delivery_seq = message.seq,
                                        error = %err,
                                        "failed to check unattended wake limit for queued delivery"
                                    );
                                    return Err(err);
                                }
                            };
                            if !admitted {
                                guard.delivering.remove(&message.seq);
                                history::mark_retained(&svc.state, id, message.seq)?;
                                resolve_dropped_question(
                                    svc,
                                    &slot,
                                    &mut guard,
                                    message.seq,
                                    "unattended wake limit reached",
                                );
                                tracing::warn!(
                                    session_id = %id,
                                    delivery_seq = message.seq,
                                    from = ?message.from,
                                    reason = "unattended wake limit reached",
                                    "retained queued delivery on queue resume"
                                );
                                continue;
                            }
                        }
                        if let Err(err) = history::bind_notify(&svc.state, id, message.seq, &next) {
                            tracing::warn!(
                                session_id = %id,
                                delivery_seq = message.seq,
                                error = %err,
                                "failed to bind notify for queued delivery"
                            );
                        }
                        let turn = Turn::new(next, message_steerable(svc, id), message.depth);
                        guard.active = Some(turn.clone());
                        guard.working = true;
                        svc.notify_turn_change();
                        session.set_event_lock(slot.event_lock.clone());
                        observe(&mut session, &slot, svc);
                        let surface = guard.surfaces.remove(&message.seq);
                        let injected = guard.take_injected();
                        let delivery_seq = message.seq;
                        let turn_id = turn.id.clone();
                        let work = Work {
                            op: TurnOp::Message(message.text),
                            images: message.images,
                            source_seq: Some(message.seq),
                            origin: message.origin,
                            from: message.from,
                            from_name: message.from_name,
                            surface,
                            injected,
                            turn,
                        };
                        let svc = svc.clone();
                        let slot = slot.clone();
                        tracing::debug!(
                            session_id = %id,
                            delivery_seq,
                            turn_id = %turn_id,
                            "dispatched queued delivery on queue resume"
                        );
                        thread::spawn(move || drive(session, config, slot, work, svc));
                        break;
                    }
                }
            }
        }
        QueueAction::Move(seq, _) | QueueAction::Edit(seq, _) | QueueAction::Remove(seq) => {
            if let Err(err) = guard.ensure_undelivered(id, seq) {
                tracing::debug!(
                    session_id = %id,
                    delivery_seq = seq,
                    error = %err,
                    "queue control rejected; delivery already started or finished"
                );
                return Err(err);
            }
            let pos = pending
                .iter()
                .position(|m| m.seq == seq)
                .ok_or("message already delivered or removed")?;
            let item = &pending[pos];
            let user_move = sender.is_none()
                && matches!(action, QueueAction::Move(..))
                && item.kind == "queue"
                && item.can_route;
            if !owned(item) && !user_move {
                return Err("you may not modify another sender's message".into());
            }
            match action {
                QueueAction::Move(_, before) => {
                    let ranks = pending.iter().map(|m| m.order_seq).collect::<Vec<_>>();
                    let item = pending.remove(pos);
                    let index = if let Some(target) = before {
                        guard.ensure_undelivered(id, target)?;
                        pending
                            .iter()
                            .position(|m| {
                                m.seq == target
                                    && m.kind == "queue"
                                    && (sender.is_none() || owned(m))
                            })
                            .ok_or("destination already delivered or removed")?
                    } else {
                        pending.len()
                    };
                    pending.insert(index, item);
                    let order = pending
                        .iter_mut()
                        .zip(ranks)
                        .map(|(m, r)| {
                            m.order_seq = r;
                            (m.seq, r)
                        })
                        .collect::<HashMap<_, _>>();
                    publish_session_event(
                        svc,
                        &slot,
                        &mut guard,
                        "inbox",
                        "inbox_order",
                        &json!(order),
                    )?;
                    guard
                        .queue
                        .make_contiguous()
                        .sort_by_key(|m| order.get(&m.seq).copied().unwrap_or(m.seq));
                }
                QueueAction::Edit(_, text) => {
                    if text.trim().is_empty() {
                        return Err("empty message".into());
                    }
                    let original = guard
                        .queue
                        .iter()
                        .enumerate()
                        .find(|(_, m)| m.seq == seq)
                        .map(|(i, m)| (i, m.clone()));
                    let mut payload = history::delivery_events(&svc.state, id, seq)?
                        .remove(0)
                        .payload;
                    payload["text"] = json!(text);
                    payload["order_seq"] = json!(pending[pos].order_seq);
                    let event = append_inbox(
                        svc,
                        &slot,
                        &mut guard,
                        "inbox",
                        "inbox_queued",
                        payload,
                        Some(seq),
                        None,
                    )?;
                    if let Some((index, mut message)) = original {
                        message.seq = event.seq;
                        message.text = text;
                        guard.queue.insert(index, message);
                    }
                    pending = history::pending_inbox(&svc.state, id)?;
                }
                QueueAction::Remove(_) => {
                    abandon(svc, &slot, &mut guard, seq, None, None)?;
                    pending.remove(pos);
                    tracing::debug!(
                        session_id = %id,
                        delivery_seq = seq,
                        "removed queued delivery"
                    );
                }
                _ => unreachable!(),
            }
        }
    }
    if sender.is_some() {
        pending.retain(owned)
    }
    Ok(SessionPendingResult {
        session_id: id.to_owned(),
        pending,
        paused: guard.queue_paused,
    })
}

pub(super) fn receive_delivery(
    svc: &Service,
    key: &str,
    r: &history::delivery::Request,
) -> Result<Value> {
    let id = &r.session_id;
    let slot = slot(&svc.registry, &svc.state, id)?;
    let _life = svc.lifecycle.lock().unwrap();
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if guard.undoing
        || svc.stopping.load(Ordering::Relaxed)
        || history::worktree_removed(&svc.state, id)?
    {
        return Err("session unavailable".into());
    }
    if svc
        .agents()
        .max_wake_depth
        .is_some_and(|limit| r.depth > limit)
        || r.depth == 0
    {
        return Ok(json!({"status":"denied"}));
    }
    ensure_not_foreground(&svc.state, id, &guard)?;
    history::delivery::receive(&svc.state, key, r, |event| {
        notify_watchers(id, &slot.workspace, &slot.project, &svc.watchers, event);
        send_event(&mut guard, event);
        if event.payload["paused"] == true {
            return;
        }
        guard.queue.push_back(InboxMessage {
            seq: event.seq,
            text: event.payload["text"].as_str().unwrap().to_owned(),
            images: Vec::new(),
            origin: None,
            from: event.payload["from"].as_str().map(str::to_owned),
            from_name: None,
            depth: r.depth,
            how: "queue".into(),
            todo: None,
            mode: None,
            sandbox: None,
        });
    })
}
