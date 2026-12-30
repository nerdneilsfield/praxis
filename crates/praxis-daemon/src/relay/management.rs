//! The initiating RPC connection owns the connector's control stream, just as the CLI does.
use super::{
    Daemon, Settings, control_socket, load_devices, registrations, revoke_all, site_dir, site_name,
};
use crate::rpc::types::{RelayManageParams as Request, RelayManageResult as Reply, RelaySite};
use std::{fs, path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::UnixStream,
    sync::Mutex,
    time::{Instant, timeout, timeout_at},
};

type Stream = Lines<BufReader<UnixStream>>;
struct Pending {
    id: String,
    stream: Stream,
    deadline: Instant,
    fingerprint: Option<String>,
}

#[derive(Default)]
pub(crate) struct Pairing(Mutex<Option<Pending>>);

fn list(state: &Path, settings: &Daemon) -> Reply {
    let found = registrations(state);
    let mut errors = found.errors;
    let mut sites = Vec::new();
    for (site, dir) in found.sites {
        let load = || -> crate::Result<RelaySite> {
            let config: Settings = serde_json::from_slice(&fs::read(dir.join("config.json"))?)?;
            Ok(RelaySite {
                site: site.clone(),
                relay: config.browser_endpoints().0.to_owned(),
                name: config.name,
                app: config.app.or_else(|| settings.relay.app_url.clone()),
                devices: load_devices(&dir)?.into_keys().collect(),
            })
        };
        match load() {
            Ok(item) => sites.push(item),
            Err(error) => errors.push(format!("{site}: {error}")),
        }
    }
    Reply::Sites { sites, errors }
}

async fn line(stream: &mut Stream) -> Result<String, String> {
    match stream.next_line().await.map_err(|e| e.to_string())? {
        Some(line) if line.starts_with("error ") => Err(line[6..].to_string()),
        Some(line) => Ok(line),
        None => Err("配对邀请已失效或连接已关闭".into()),
    }
}

impl Pairing {
    pub(crate) async fn manage(
        &self,
        state: &Path,
        settings: &Daemon,
        request: Request,
    ) -> Result<Reply, String> {
        match request {
            Request::List => return Ok(list(state, settings)),
            Request::Revoke { device } => {
                revoke_all(state, &device)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(Reply::Revoked);
            }
            _ => {}
        }
        let mut slot = self.0.lock().await;
        let id = match &request {
            Request::Pair { site, app } => {
                let socket = control_socket(&site_dir(state, &site_name(site)?));
                let cmd = serde_json::json!({"pair":true, "app":app, "default_app":settings.relay.app_url});
                let (stream, url) = timeout(Duration::from_secs(5), async {
                    let mut conn = UnixStream::connect(socket)
                        .await
                        .map_err(|_| "Relay 连接器未运行")?;
                    conn.write_all(format!("{cmd}\n").as_bytes())
                        .await
                        .map_err(|e| e.to_string())?;
                    let mut stream = BufReader::new(conn).lines();
                    let url = line(&mut stream).await?;
                    Ok::<_, String>((stream, url))
                })
                .await
                .map_err(|_| "Relay 连接器无响应")??;
                if !url.contains("#offer=") {
                    return Err("未收到配对邀请".into());
                }
                let invitation = uuid::Uuid::new_v4().to_string();
                let ttl_secs = super::INVITE_TTL.as_secs();
                *slot = Some(Pending {
                    id: invitation.clone(),
                    stream,
                    deadline: Instant::now() + super::INVITE_TTL,
                    fingerprint: None,
                });
                #[cfg(feature = "web")]
                let qr = praxis_web::auth::pair_qr(&url);
                #[cfg(not(feature = "web"))]
                let qr = None;
                return Ok(Reply::Invitation {
                    invitation,
                    url,
                    qr,
                    ttl_secs,
                });
            }
            Request::Poll { invitation }
            | Request::Confirm { invitation, .. }
            | Request::Cancel { invitation } => invitation,
            _ => unreachable!(),
        };
        let mut pending = slot
            .take_if(|p| &p.id == id)
            .ok_or("邀请不属于当前连接或已结束")?;
        if matches!(request, Request::Cancel { .. }) {
            return Ok(Reply::Cancelled);
        }
        if Instant::now() >= pending.deadline {
            return Err("配对邀请已过期".into());
        }
        if let Request::Confirm { device, .. } = request {
            if pending.fingerprint.as_ref() != Some(&device) {
                return Err("设备指纹不匹配".into());
            }
            pending
                .stream
                .get_mut()
                .get_mut()
                .write_all(b"y\n")
                .await
                .map_err(|e| e.to_string())?;
            let receipt = timeout_at(pending.deadline, line(&mut pending.stream))
                .await
                .map_err(|_| "确认超时，请刷新设备列表核实结果")??;
            if receipt != format!("Paired {device}") {
                return Err("未收到配对回执，请刷新设备列表".into());
            }
            return Ok(Reply::Paired { device });
        }
        // next_line is cancellation safe. A short poll also notices an invitation replaced from the CLI.
        if let Ok(result) = timeout(Duration::from_millis(25), line(&mut pending.stream)).await {
            let message = result?;
            pending.fingerprint = Some(
                message
                    .strip_prefix("confirm ")
                    .ok_or("无效的指纹请求")?
                    .to_owned(),
            );
        }
        let reply = match pending.fingerprint.clone() {
            Some(device) => Reply::Confirm { device },
            None => Reply::Waiting,
        };
        *slot = Some(pending);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn invitation_is_scoped_to_connection_and_displayed_fingerprint() {
        let state = tempfile::tempdir().unwrap();
        let dir = site_dir(state.path(), "default");
        fs::create_dir_all(&dir).unwrap();
        let listener = UnixListener::bind(control_socket(&dir)).unwrap();
        let connector = tokio::spawn(async move {
            for expect_confirmation in [false, true] {
                let mut ctl = BufReader::new(listener.accept().await.unwrap().0).lines();
                let cmd: serde_json::Value =
                    serde_json::from_str(&line(&mut ctl).await.unwrap()).unwrap();
                assert_eq!(cmd["pair"], true);
                ctl.get_mut()
                    .get_mut()
                    .write_all(b"https://app.invalid/#offer=fixture\nconfirm abc\n")
                    .await
                    .unwrap();
                let answer = ctl.next_line().await.unwrap();
                if expect_confirmation {
                    assert_eq!(answer.as_deref(), Some("y"));
                    ctl.get_mut()
                        .get_mut()
                        .write_all(b"Paired abc\n")
                        .await
                        .unwrap();
                } else {
                    assert!(answer.is_none());
                }
            }
        });
        let settings = Daemon::default();
        let owner = Pairing::default();
        let request = |r| owner.manage(state.path(), &settings, r);
        for device in ["wrong", "abc"] {
            let Reply::Invitation { invitation, .. } = request(Request::Pair {
                site: "default".into(),
                app: None,
            })
            .await
            .unwrap() else {
                panic!()
            };
            let poll = Request::Poll {
                invitation: invitation.clone(),
            };
            assert!(
                Pairing::default()
                    .manage(state.path(), &settings, poll.clone())
                    .await
                    .is_err()
            );
            assert!(
                matches!(request(poll.clone()).await, Ok(Reply::Confirm {device}) if device == "abc")
            );
            let result = request(Request::Confirm {
                invitation,
                device: device.into(),
            })
            .await;
            assert_eq!(matches!(result, Ok(Reply::Paired { .. })), device == "abc");
            assert!(request(poll).await.is_err());
        }
        connector.await.unwrap();
    }
}
