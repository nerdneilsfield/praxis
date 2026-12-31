use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, Request},
    http::StatusCode,
};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use tokio::{
    sync::{Mutex as AsyncMutex, mpsc},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::token;

const CONNECTIONS: usize = 8;
const PENDING: usize = 4;
const QUEUE: usize = 8;
const CLAIM_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const SEND_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
pub struct Offer {
    id: String,
    ticket: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Browser,
    Connector,
}

pub struct Live {
    max_connections: usize,
    routes: HashMap<String, Control>,
    tickets: HashMap<String, Endpoint>,
}

struct Control {
    instance: Option<String>,
    disconnected: Option<Instant>,
    notices: mpsc::Sender<Bytes>,
    stream: Lease,
    pairs: Vec<[String; 2]>,
    next_open: Instant,
}

struct Endpoint {
    side: Side,
    incoming: Option<mpsc::Receiver<Bytes>>,
    outgoing: Arc<AsyncMutex<Upload>>,
    stream: Lease,
}

pub struct Upload {
    peer: mpsc::Sender<Bytes>,
    closed: CancellationToken,
    next: u64,
}

// Downloads share a token independent of the replaceable control stream.
// Dropping either download stops the other and any blocked POST.
struct Lease {
    closed: CancellationToken,
    deadline: Arc<Mutex<Instant>>,
}

impl Lease {
    fn new(closed: CancellationToken) -> Self {
        Self {
            closed,
            deadline: Arc::new(Mutex::new(Instant::now() + CLAIM_TIMEOUT)),
        }
    }

    fn expired(&self) -> bool {
        if Instant::now() >= *self.deadline.lock().unwrap() {
            self.closed.cancel();
        }
        self.closed.is_cancelled()
    }

    fn body(&self, rx: mpsc::Receiver<Bytes>, control: bool) -> Body {
        *self.deadline.lock().unwrap() = Instant::now() + IDLE_TIMEOUT;
        // Capture the guard before the first poll. Even a never-read response
        // must release its tickets when the HTTP request is cancelled.
        let state = (rx, self.deadline.clone(), self.closed.clone().drop_guard());
        let data = stream::unfold(state, move |(mut rx, deadline, guard)| async move {
            let bytes = if control {
                // Keep idle controls staggered after a fleet reconnect.
                let heartbeat = Duration::from_millis(rand::random_range(15_000..=25_000));
                timeout(heartbeat, rx.recv())
                    .await
                    .unwrap_or_else(|_| Some(Bytes::from_static(b"\n")))?
            } else {
                rx.recv().await?
            };
            *deadline.lock().unwrap() = Instant::now() + IDLE_TIMEOUT;
            Some((Ok::<_, Infallible>(bytes), (rx, deadline, guard)))
        });
        Body::from_stream(data.take_until(self.closed.clone().cancelled_owned()))
    }
}

impl Control {
    fn close_pairs(&mut self, tickets: &mut HashMap<String, Endpoint>) {
        for [a, b] in self.pairs.drain(..) {
            tickets.remove(&a).unwrap().stream.closed.cancel();
            tickets.remove(&b);
        }
    }

    fn prune(&mut self, tickets: &mut HashMap<String, Endpoint>) {
        let offline = self.stream.closed.is_cancelled();
        self.pairs.retain(|[a, b]| {
            if tickets[a].stream.expired()
                || tickets[b].stream.expired()
                || (offline && (tickets[a].incoming.is_some() || tickets[b].incoming.is_some()))
            {
                tickets.remove(a).unwrap().stream.closed.cancel();
                tickets.remove(b);
                return false;
            }
            true
        });
    }
}

impl Live {
    pub fn new(max_connections: usize) -> Self {
        Self {
            max_connections,
            routes: HashMap::new(),
            tickets: HashMap::new(),
        }
    }

    // Also covers unclaimed tickets and stalled HTTP writers whose bodies
    // are no longer being polled by the server.
    pub fn reap(&mut self) {
        self.routes.retain(|_, control| {
            let expired = control.stream.expired();
            control.prune(&mut self.tickets);
            if !expired {
                return true;
            }
            let since = control.disconnected.get_or_insert_with(Instant::now);
            if control.instance.is_none() || since.elapsed() >= CLAIM_TIMEOUT {
                control.close_pairs(&mut self.tickets);
            }
            !control.pairs.is_empty()
        });
    }

    pub fn control(&mut self, route: String, instance: Option<String>) -> Body {
        let (notices, rx) = mpsc::channel(CONNECTIONS);
        let stream = Lease::new(CancellationToken::new());
        let body = stream.body(rx, true);
        let mut control = Control {
            instance,
            notices,
            stream,
            pairs: Vec::new(),
            next_open: Instant::now(),
            disconnected: None,
        };
        if let Some(mut old) = self.routes.remove(&route) {
            old.stream.closed.cancel();
            if control.instance.is_some()
                && old.instance == control.instance
                && old
                    .disconnected
                    .is_none_or(|since| since.elapsed() < CLAIM_TIMEOUT)
            {
                old.prune(&mut self.tickets);
                control.pairs = old.pairs;
                control.next_open = old.next_open;
            } else {
                old.close_pairs(&mut self.tickets);
            }
        }
        self.routes.insert(route, control);
        body
    }

    pub fn open(&mut self, route: &str) -> Result<Offer, StatusCode> {
        let control = self
            .routes
            .get_mut(route)
            .filter(|c| !c.stream.expired())
            .ok_or(StatusCode::NOT_FOUND)?;
        control.prune(&mut self.tickets);
        let pending = control
            .pairs
            .iter()
            .filter(|pair| pair.iter().any(|key| self.tickets[key].incoming.is_some()))
            .count();
        // Allow a full set of tabs at once, then replenish one opening per second.
        // Count accepted opens even when a peer immediately drops its tickets.
        let now = Instant::now();
        if control.next_open > now + Duration::from_secs((CONNECTIONS - 1) as u64)
            || self.tickets.len() / 2 >= self.max_connections
            || control.pairs.len() >= CONNECTIONS
            || pending >= PENDING
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }

        let browser = Offer {
            id: token(),
            ticket: token(),
        };
        let connector = Offer {
            id: browser.id.clone(),
            ticket: token(),
        };
        let mut notice = serde_json::to_vec(&connector).unwrap();
        notice.push(b'\n');
        control
            .notices
            .try_send(notice.into())
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;

        control.next_open = control.next_open.max(now) + Duration::from_secs(1);
        let closed = if control.instance.is_some() {
            CancellationToken::new()
        } else {
            control.stream.closed.child_token()
        };
        let (to_browser, browser_rx) = mpsc::channel(QUEUE);
        let (to_connector, connector_rx) = mpsc::channel(QUEUE);
        for (ticket, side, incoming, peer) in [
            (&browser.ticket, Side::Browser, browser_rx, to_connector),
            (&connector.ticket, Side::Connector, connector_rx, to_browser),
        ] {
            self.tickets.insert(
                ticket.clone(),
                Endpoint {
                    side,
                    incoming: Some(incoming),
                    outgoing: Arc::new(AsyncMutex::new(Upload {
                        peer,
                        closed: closed.clone(),
                        next: 0,
                    })),
                    stream: Lease::new(closed.clone()),
                },
            );
        }
        control
            .pairs
            .push([browser.ticket.clone(), connector.ticket]);
        Ok(browser)
    }

    fn endpoint(&mut self, ticket: &str, side: Option<Side>) -> Result<&mut Endpoint, StatusCode> {
        self.tickets
            .get_mut(ticket)
            .filter(|ep| side.is_none_or(|s| s == ep.side) && !ep.stream.expired())
            .ok_or(StatusCode::UNAUTHORIZED)
    }

    pub fn down(&mut self, ticket: &str, side: Option<Side>) -> Result<Body, StatusCode> {
        let ep = self.endpoint(ticket, side)?;
        let rx = ep.incoming.take().ok_or(StatusCode::CONFLICT)?;
        Ok(ep.stream.body(rx, false))
    }

    pub fn upload(
        &mut self,
        ticket: &str,
        side: Option<Side>,
    ) -> Result<Arc<AsyncMutex<Upload>>, StatusCode> {
        Ok(self.endpoint(ticket, side)?.outgoing.clone())
    }
}

impl Upload {
    pub async fn send(
        &mut self,
        sequence: u64,
        request: Request,
    ) -> Result<StatusCode, StatusCode> {
        if sequence != self.next {
            return Err(StatusCode::CONFLICT);
        }
        let read = timeout(Duration::from_secs(30), Bytes::from_request(request, &()));
        let bytes = self
            .closed
            .run_until_cancelled(read)
            .await
            .ok_or(StatusCode::UNAUTHORIZED)?
            .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
            .map_err(|err| err.status())?;
        tokio::select! {
            biased;
            _ = self.closed.cancelled() => Err(StatusCode::UNAUTHORIZED),
            result = self.peer.send_timeout(bytes, SEND_TIMEOUT) => match result {
                Ok(()) => {
                    self.next += 1;
                    Ok(StatusCode::NO_CONTENT)
                }
                Err(mpsc::error::SendTimeoutError::Timeout(_)) => {
                    self.closed.cancel();
                    Err(StatusCode::GATEWAY_TIMEOUT)
                }
                Err(mpsc::error::SendTimeoutError::Closed(_)) => Err(StatusCode::UNAUTHORIZED),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn full_queue_times_out_both_tickets_without_closing_control() {
        let mut live = Live::new(128);
        let _control = live.control("route".into(), None);
        let offer = live.open("route").unwrap();
        let mut download = live.down(&offer.ticket, None).unwrap().into_data_stream();
        let upload = live.upload(&offer.ticket, None).unwrap();
        let mut upload = upload.lock().await;
        for seq in 0..QUEUE {
            upload
                .send(seq as u64, Request::new(Body::from("batch")))
                .await
                .unwrap();
        }
        let result = upload
            .send(QUEUE as u64, Request::new(Body::from("overflow")))
            .await;
        assert_eq!(result, Err(StatusCode::GATEWAY_TIMEOUT));
        assert!(download.next().await.is_none());
        assert!(live.upload(&offer.ticket, None).is_err());
        assert!(live.open("route").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_same_connector_can_keep_claimed_channels_across_control_loss() {
        let mut live = Live::new(8);
        let control = live.control("route".into(), Some("host".into()));
        let browser = live.open("route").unwrap();
        let connector = live.routes["route"].pairs[0][1].clone();
        let mut down = live.down(&browser.ticket, None).unwrap().into_data_stream();
        let _peer = live.down(&connector, None).unwrap();
        let upload = live.upload(&connector, None).unwrap();
        drop(control);
        live.reap();
        assert!(live.open("route").is_err());
        for seq in 0..2 {
            upload
                .lock()
                .await
                .send(seq, Request::new(Body::from("ok")))
                .await
                .unwrap();
            assert_eq!(down.next().await.unwrap().unwrap().as_ref(), b"ok");
            let control = live.control("route".into(), Some("host".into()));
            drop(control);
        }
        let _new = live.control("route".into(), Some("other".into()));
        assert!(down.next().await.is_none());
        assert!(live.tickets.is_empty());
        let offer = live.open("route").unwrap();
        let _rx = live.down(&offer.ticket, None).unwrap();
        let peer = live.routes["route"].pairs[0][1].clone();
        let _tx = live.down(&peer, None).unwrap();
        drop(_new);
        live.reap();
        assert!(live.upload(&offer.ticket, None).is_ok());
        tokio::time::advance(CLAIM_TIMEOUT).await;
        live.reap();
        assert!(live.upload(&offer.ticket, None).is_err());
        assert!(live.routes.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn pending_limit_expires_and_old_control_cannot_close_new_lease() {
        let mut live = Live::new(128);
        let mut old = live.control("route".into(), None).into_data_stream();
        assert_eq!(old.next().await.unwrap().unwrap().as_ref(), b"\n");
        for _ in 0..PENDING {
            live.open("route").unwrap();
        }
        assert!(matches!(
            live.open("route"),
            Err(StatusCode::TOO_MANY_REQUESTS)
        ));
        tokio::time::advance(CLAIM_TIMEOUT).await;
        live.reap();
        let offer = live.open("route").unwrap();
        let mut download = live.down(&offer.ticket, None).unwrap().into_data_stream();
        let new = live.control("route".into(), None);
        assert!(download.next().await.is_none());
        assert!(live.upload(&offer.ticket, None).is_err());
        drop(old);
        let fresh = live.open("route").unwrap();
        drop(new);
        assert!(live.down(&fresh.ticket, None).is_err());
    }
}
