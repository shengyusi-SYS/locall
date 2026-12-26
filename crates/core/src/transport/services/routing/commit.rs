//! Only the provider submits a selection. Keep the change lock until both
//! peers agree, including when a reply was lost or persistence failed.
use super::{
    Node, PathChoice, PathStrategy, Response, Result, ServiceRequest, Session, TransportRuntime,
    excluded, session_gone, unavailable,
};
use crate::{AdaptivePath, LinkMode, PathPreference};
use tokio::sync::MutexGuard;

impl Session {
    // All incoming changes on a service connection have the same initiator
    // and use bidirectional streams. Fence an older request even if the newer
    // one is refused. A local choice has no peer stream number.
    async fn order_change(&self, stream: Option<u64>) -> Result<MutexGuard<'_, Option<u64>>> {
        let mut last = self.routing.changes.lock().await;
        if let Some(index) = stream {
            if last.is_some_and(|previous| previous >= index) {
                return Err(unavailable());
            }
            *last = Some(index);
        }
        Ok(last)
    }
}

impl TransportRuntime {
    pub(super) async fn accept_selection(
        &self,
        node: &Node,
        session: &Session,
        preference: PathPreference,
        stream: u64,
    ) -> Result<()> {
        let _change = session.order_change(Some(stream)).await?;
        if preference.adaptive.is_some() && self.measurement_busy() {
            return Err(excluded());
        }
        session.apply_selected(preference, &self.infrastructure.tracker, None)?;
        self.connect_preferred_tcp(node, session);
        Ok(())
    }

    // The provider serializes choices from either end of a service connection.
    pub(super) async fn change_path(
        &self,
        node: &Node,
        session: &Session,
        service: &str,
        choice: PathChoice,
        stream: Option<u64>,
    ) -> Result<()> {
        let _change = session.order_change(stream).await?;
        let previous = session.routing.preference();
        let mut preference = match choice {
            PathChoice::Optimize { strategy, path_id } => {
                if previous.strategy != strategy
                    || previous.manual_id().is_some()
                    || self.measurement_busy()
                {
                    return Err(unavailable());
                }
                if strategy == PathStrategy::Bandwidth && session.link.mode == LinkMode::Auto {
                    session.quality.lock().unwrap().recheck();
                    return Ok(());
                }
                let id = path_id.ok_or_else(unavailable)?;
                session.eligible(&id)?;
                let revision = session.quality.lock().unwrap().revision;
                return self
                    .commit_selection(
                        node,
                        session,
                        PathPreference {
                            adaptive: Some(AdaptivePath {
                                id,
                                reason: strategy.selection_reason(),
                            }),
                            ..previous
                        },
                        Some(revision),
                    )
                    .await;
            }
            PathChoice::Prefer(strategy) => {
                if session.link.mode != LinkMode::Auto {
                    return Err(excluded());
                }
                if previous.strategy == strategy {
                    return Ok(());
                }
                PathPreference {
                    strategy,
                    ..previous.clone()
                }
            }
            PathChoice::Auto => PathPreference {
                strategy: previous.strategy,
                ..Default::default()
            },
            PathChoice::Pin(id) => {
                let (_, target) = session.eligible(&id)?;
                PathPreference {
                    strategy: previous.strategy,
                    pinned: Some(target),
                    pinned_id: Some(id),
                    ..Default::default()
                }
            }
            PathChoice::Select(id) => {
                session.eligible(&id)?;
                PathPreference {
                    temporary: (previous.pinned_id.as_ref() != Some(&id)).then_some(id),
                    ..previous.clone()
                }
            }
        };
        preference.adaptive = session
            .latency_path(&preference, true)
            .map(|id| AdaptivePath {
                id: id.to_string(),
                reason: preference.strategy.selection_reason(),
            });
        self.commit_selection(node, session, preference.clone(), None)
            .await?;
        if previous.pinned != preference.pinned || previous.strategy != preference.strategy {
            let connection = session.connection.clone();
            if let Err(error) = node
                .save_path_preference(
                    connection.remote_id().to_string(),
                    service.to_owned(),
                    preference,
                    move || connection.close_reason().is_none(),
                )
                .await
            {
                self.restore_selection(node, session, Some(previous))
                    .await?;
                return Err(error);
            }
        }
        session.quality.lock().unwrap().recheck();
        self.connect_preferred_tcp(node, session);
        Ok(())
    }

    // The caller holds the session's change lock. A rejected command (or one
    // never sent) changes nothing. An unreadable reply requires reconciliation.
    pub(in crate::transport::services) async fn commit_selection(
        &self,
        node: &Node,
        session: &Session,
        preference: PathPreference,
        revision: Option<u64>,
    ) -> Result<()> {
        let pending = session
            .send_command(node, ServiceRequest::ApplyPath(preference.clone()))
            .await?;
        let result = match pending.read().await {
            Ok(reply) => match session.accept_reply(node, reply).await? {
                Response::Ready => {
                    session.apply_selected(preference, &self.infrastructure.tracker, revision)
                }
                _ => Err(unavailable()),
            },
            Err(error) => Err(error),
        };
        if result.is_err() {
            self.restore_selection(node, session, None).await?;
        }
        result
    }

    // An unconfirmed change leaves our own choice intact. Only a failed save
    // or the end of a trial requires undoing a local change as well.
    pub(in crate::transport::services) async fn restore_selection(
        &self,
        node: &Node,
        session: &Session,
        local: Option<PathPreference>,
    ) -> Result<()> {
        let result = async {
            if let Some(previous) = local {
                session.apply_selected(previous, &self.infrastructure.tracker, None)?;
            }
            let restore = ServiceRequest::ApplyPath(session.routing.preference());
            session.request(node, restore).await
        }
        .await;
        if let Err(error) = result {
            if session.connection.close_reason().is_none() {
                tracing::warn!(session = %session.routing.id, code = %error.code,
                    "Could not confirm path recovery, closing service connection");
                session
                    .connection
                    .close(0u32.into(), b"path recovery failed");
            }
            return Err(session_gone());
        }
        Ok(())
    }
}
