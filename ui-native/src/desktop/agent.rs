// SPDX-License-Identifier: MIT
//! The desktop agent: while the app runs it does what actions need a desktop session for
//! (keys, programs, links, what plays) for a daemon that cannot reach the desktop.
//!
//! Only the Windows service is such a daemon; any other does these things itself and declines
//! agents (`ogmd` has a registry of agents only as a service). So only the Windows app
//! registers. That is also why `ogm-desktop` is a dependency on Windows only: on Linux it would
//! turn on zbus' `tokio` feature for the whole program, and GPUI's file dialogs and color
//! scheme use the same zbus outside of tokio, where it then panics.

use std::sync::Arc;

use ogm_protocol::api::AgentPerformer;

/// Makes the performer for one connection. What it started for the daemon ends with it.
pub type NewAgent = fn() -> Arc<dyn AgentPerformer>;

/// `None`: no daemon of this system needs an agent.
pub fn for_this_system() -> Option<NewAgent> {
    #[cfg(windows)]
    return Some(|| Arc::new(performer::Performer(ogm_desktop::LocalDesktop::new())));
    #[cfg(not(windows))]
    None
}

#[cfg(any(windows, test))]
mod performer {
    use ogm_protocol::api::AgentPerformer;
    use ogm_protocol::desktop::{Desktop, DesktopAction, DesktopQuery};
    use ogm_protocol::rpc::RpcError;
    use serde_json::Value;

    /// As `ogm_daemon::DesktopPerformer`, whose crate would bring the whole core.
    pub struct Performer<D>(pub D);

    #[async_trait::async_trait]
    impl<D: Desktop> AgentPerformer for Performer<D> {
        async fn perform(&self, action: Value) -> Result<Value, RpcError> {
            let action: DesktopAction =
                serde_json::from_value(action).map_err(RpcError::invalid_params)?;
            tracing::debug!(?action, "agent: performing");
            let done = self.0.perform(action).await;
            done.map_err(|e| RpcError::new(RpcError::UNSUPPORTED, e))?;
            Ok(Value::Null)
        }

        async fn query(&self, query: Value) -> Result<Value, RpcError> {
            let query: DesktopQuery =
                serde_json::from_value(query).map_err(RpcError::invalid_params)?;
            let answer = self.0.query(query).await;
            answer.map_err(|e| RpcError::new(RpcError::UNSUPPORTED, e))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::StreamExt as _;
    use ogm_platform::{Endpoint, Scope};
    use ogm_protocol::desktop::{Desktop, DesktopAction, DesktopQuery};
    use ogm_protocol::rpc::{Handler, Params, Peer, Reply, RpcError};
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use super::performer::Performer;
    use super::*;
    use crate::backend::native::NativeBackend;
    use crate::backend::{Backend as _, Connection, Update};

    /// A desktop that knows one program and cannot lock the screen.
    struct FakeDesktop;

    #[async_trait::async_trait]
    impl Desktop for FakeDesktop {
        async fn perform(&self, action: DesktopAction) -> Result<(), String> {
            match action {
                DesktopAction::Session(_) => Err("no session".into()),
                _ => Ok(()),
            }
        }

        async fn query(&self, query: DesktopQuery) -> Result<Value, String> {
            assert_eq!(query, DesktopQuery::Apps);
            Ok(json!([{"id": "edit", "name": "Editor"}]))
        }
    }

    /// A daemon that takes agents, or not, and passes on those that register.
    struct FakeDaemon {
        takes_agents: bool,
        agents: mpsc::UnboundedSender<Peer>,
    }

    #[async_trait::async_trait]
    impl Handler for FakeDaemon {
        async fn request(&self, peer: &Peer, method: &str, _: Params) -> Result<Reply, RpcError> {
            if method == "agent.register" {
                if !self.takes_agents {
                    return Err(RpcError::method_not_found(method));
                }
                let _ = self.agents.send(peer.clone());
            }
            Ok(Value::Null.into())
        }
    }

    /// Connects an app to a new daemon; also gives the peer that registered as its agent.
    async fn connect(
        name: &str,
        agent: Option<NewAgent>,
        takes_agents: bool,
    ) -> (NativeBackend, Peer) {
        let name = format!("ogm-agent-{name}-{}", std::process::id());
        let endpoint = if cfg!(windows) {
            Endpoint::Pipe(name)
        } else {
            Endpoint::Path(std::env::temp_dir().join(name).join("ogm.sock"))
        };
        let listener = ogm_platform::listen(&endpoint, Scope::User).await.unwrap();
        let (agents, mut registered) = mpsc::unbounded_channel();
        let app = NativeBackend::connect(endpoint.clone(), agent).unwrap();
        let ((reader, writer), _) = listener.accept().await.unwrap();
        let daemon = Arc::new(FakeDaemon {
            takes_agents,
            agents,
        });
        let (peer, _) = Peer::start(reader, writer, daemon);
        // It works with or without the agent.
        let first = app.updates().next().await;
        assert!(
            matches!(first, Some(Update::Connection(Connection::Daemon(_)))),
            "{first:?}"
        );
        assert_eq!(
            registered.try_recv().is_ok(),
            takes_agents && agent.is_some()
        );
        if let Endpoint::Path(path) = &endpoint {
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
        (app, peer)
    }

    fn end(app: NativeBackend) {
        // A runtime cannot be dropped inside of another.
        std::thread::spawn(move || drop(app)).join().unwrap();
    }

    const FAKE: NewAgent = || Arc::new(Performer(FakeDesktop));

    #[tokio::test(flavor = "multi_thread")]
    async fn acts_for_a_daemon_that_asks() {
        let (app, daemon) = connect("acts", Some(FAKE), true).await;
        let ask = |method, params| daemon.call(method, params);
        let done = ask("agent.perform", json!({"type": "text", "value": "hello"})).await;
        assert_eq!(done.unwrap(), Value::Null);
        let apps = ask("agent.query", json!({"type": "apps"})).await;
        assert_eq!(apps.unwrap(), json!([{"id": "edit", "name": "Editor"}]));

        let failed = ask("agent.perform", json!({"type": "session", "value": "lock"})).await;
        let failed = failed.unwrap_err();
        assert_eq!(
            (failed.code, failed.message.as_str()),
            (RpcError::UNSUPPORTED, "no session")
        );
        let unknown = ask("agent.perform", json!({"type": "explode"})).await;
        assert_eq!(unknown.unwrap_err().code, RpcError::INVALID_PARAMS);
        end(app);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_daemon_may_decline() {
        let (app, daemon) = connect("declined", Some(FAKE), false).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!daemon.is_closed());
        end(app);
        // As on every system but Windows.
        let (app, _daemon) = connect("none", None, true).await;
        end(app);
    }
}
