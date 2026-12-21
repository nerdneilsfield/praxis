//! ACP v1 process client used by daemon session backends.
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{
    ConnectionTo,
    schema::{
        ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest, SessionNotification,
        TextContent,
    },
};
use agent_client_protocol::{AcpAgent, Agent, Client};
use std::{
    path::{Path, PathBuf},
    str::FromStr,
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpProfile {
    pub name: String,
    pub command: String,
    pub workspace: PathBuf,
}
impl AcpProfile {
    pub fn validate(&self) -> std::io::Result<()> {
        if !self.workspace.is_absolute() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "ACP workspace must be absolute",
            ));
        }
        if !self.workspace.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "ACP workspace does not exist",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpUpdate {
    Notification(String),
    Finished(String),
    Failed(String),
    Cancelled,
}

impl AcpUpdate {
    pub fn text(value: impl Into<String>) -> Self {
        Self::Notification(value.into())
    }
    pub fn thought(value: impl Into<String>) -> Self {
        Self::Notification(value.into())
    }
    pub fn tool(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self::Notification(format!("tool:{}:{}", id.into(), title.into()))
    }
}

#[derive(Clone, Default)]
pub struct AcpCancellation {
    requested: Arc<AtomicBool>,
}
impl AcpCancellation {
    pub fn cancel(&self) {
        self.requested.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }
}

pub struct AcpClient {
    profile: AcpProfile,
    cancellation: AcpCancellation,
}
impl AcpClient {
    pub fn new(profile: AcpProfile) -> Self {
        Self {
            profile,
            cancellation: AcpCancellation::default(),
        }
    }
    pub fn cancellation(&self) -> AcpCancellation {
        self.cancellation.clone()
    }
    pub async fn prompt(
        &self,
        prompt: String,
    ) -> Result<(String, Vec<AcpUpdate>), agent_client_protocol::Error> {
        if self.cancellation.is_cancelled() {
            return Ok((String::new(), vec![AcpUpdate::Cancelled]));
        }
        run_prompt_with_cancel(self.profile.clone(), prompt, self.cancellation.clone()).await
    }
}

pub async fn run_prompt(
    profile: AcpProfile,
    prompt: String,
) -> Result<(String, Vec<AcpUpdate>), agent_client_protocol::Error> {
    run_prompt_with_cancel(profile, prompt, AcpCancellation::default()).await
}

async fn run_prompt_with_cancel(
    profile: AcpProfile,
    prompt: String,
    cancellation: AcpCancellation,
) -> Result<(String, Vec<AcpUpdate>), agent_client_protocol::Error> {
    profile
        .validate()
        .map_err(|e| agent_client_protocol::Error::internal_error().data(e.to_string()))?;
    let agent = AcpAgent::from_str(&profile.command)
        .map_err(|e| agent_client_protocol::Error::internal_error().data(e.to_string()))?;
    let updates: Arc<Mutex<Vec<AcpUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&updates);
    let output = Client
        .v1()
        .on_receive_notification(
            async move |n: SessionNotification, _| {
                seen.lock()
                    .unwrap()
                    .push(AcpUpdate::Notification(format!("{:?}", n.update)));
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, move |cx: ConnectionTo<Agent>| async move {
            let _ = cx
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            let session = cx
                .send_request(NewSessionRequest::new(profile.workspace))
                .block_task()
                .await?;
            if cancellation.is_cancelled() {
                return Err(
                    agent_client_protocol::Error::internal_error().data("ACP prompt cancelled")
                );
            }
            let response = cx
                .send_request(PromptRequest::new(
                    session.session_id,
                    vec![ContentBlock::Text(TextContent::new(prompt))],
                ))
                .block_task()
                .await?;
            Ok::<_, agent_client_protocol::Error>(format!("{:?}", response.stop_reason))
        })
        .await?;
    let result = output;
    let mut events = updates.lock().unwrap().clone();
    events.push(AcpUpdate::Finished(result.clone()));
    Ok((result, events))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_requires_absolute_workspace() {
        let p = AcpProfile {
            name: "x".into(),
            command: "echo".into(),
            workspace: Path::new("relative").into(),
        };
        assert!(p.validate().is_err());
    }
    #[tokio::test]
    async fn cancelled_client_does_not_start_prompt() {
        let client = AcpClient::new(AcpProfile {
            name: "x".into(),
            command: "missing".into(),
            workspace: std::env::current_dir().unwrap(),
        });
        client.cancellation().cancel();
        let (_, events) = client.prompt("ignored".into()).await.unwrap();
        assert!(matches!(events.as_slice(), [AcpUpdate::Cancelled]));
    }
    #[test]
    fn typed_updates_are_stable() {
        assert!(matches!(AcpUpdate::text("x"), AcpUpdate::Notification(_)));
        assert!(matches!(
            AcpUpdate::thought("x"),
            AcpUpdate::Notification(_)
        ));
        assert!(matches!(
            AcpUpdate::tool("id", "title"),
            AcpUpdate::Notification(_)
        ));
    }
}

#[cfg(test)]
mod fixture_tests {
    use super::*;
    #[tokio::test]
    async fn scripted_process_completes_initialize_new_prompt() {
        let profile = AcpProfile {
            name: "fixture".into(),
            command: format!(
                "python3 {}/tests/fixtures/acp_echo.py",
                env!("CARGO_MANIFEST_DIR")
            ),
            workspace: std::env::current_dir().unwrap(),
        };
        let (stop, events) = run_prompt(profile, "hello".into()).await.unwrap();
        assert!(stop.contains("EndTurn") || stop.contains("end_turn"));
        assert!(matches!(events.last(), Some(AcpUpdate::Finished(_))));
    }
}
