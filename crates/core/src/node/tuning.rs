//! Local sender preferences. Directory refreshes never write these values.
use super::{Node, read_settings, runtime::State};
use crate::{CoreError, Result, ServiceTransport, ServiceTuning, UpdateServiceTuning};
use sqlx::types::Json;

impl State {
    pub(super) async fn service_tuning(
        &self,
        service: &str,
        peer: Option<&str>,
    ) -> Result<ServiceTuning> {
        let row = sqlx::query_scalar::<_, Json<ServiceTuning>>(
            "SELECT tuning FROM service_transport WHERE peer_id=? AND service_id=?",
        )
        .bind(peer.unwrap_or_default())
        .bind(service)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|value| value.0).unwrap_or_default())
    }
}

impl Node {
    pub(crate) async fn remote_tuning(
        &self,
        service: String,
        peer: String,
    ) -> Result<ServiceTuning> {
        self.execute(move |state| {
            Box::pin(async move { state.service_tuning(&service, Some(&peer)).await })
        })
        .await
    }

    pub async fn service_transport(
        &self,
        service: String,
        peer: Option<String>,
        patch: Option<UpdateServiceTuning>,
    ) -> Result<ServiceTransport> {
        self.execute(move |state| {
            Box::pin(async move {
                let known: bool = match &peer {
                    Some(id) => {
                        sqlx::query_scalar(
                            "SELECT EXISTS(
                                SELECT 1 FROM remote_services WHERE peer_id=?1 AND id=?2
                                UNION ALL SELECT 1 FROM entries WHERE peer_id=?1 AND service_id=?2)",
                        )
                        .bind(id)
                        .bind(&service)
                        .fetch_one(&state.pool)
                        .await?
                    }
                    None => {
                        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM services WHERE id=?)")
                            .bind(&service)
                            .fetch_one(&state.pool)
                            .await?
                    }
                };
                if !known {
                    return Err(CoreError::not_found());
                }
                let defaults = match &state.transport {
                    Some(runtime) => runtime.transport_defaults(),
                    None => read_settings(&state.pool).await?.transport.defaults(),
                };
                let old = state.service_tuning(&service, peer.as_deref()).await?;
                let overrides = patch.map_or(old, |update| old.apply(update));
                let effective = overrides.resolve(defaults);
                if overrides != old {
                    let id = peer.as_deref().unwrap_or_default();
                    if overrides == ServiceTuning::default() {
                        sqlx::query(
                            "DELETE FROM service_transport WHERE peer_id=? AND service_id=?",
                        )
                        .bind(id)
                        .bind(&service)
                        .execute(&state.pool)
                        .await?;
                    } else {
                        sqlx::query("INSERT OR REPLACE INTO service_transport
                            (peer_id, service_id, tuning) VALUES (?, ?, ?)")
                            .bind(id)
                            .bind(&service)
                            .bind(Json(overrides))
                            .execute(&state.pool)
                            .await?;
                    }
                    if effective != old.resolve(defaults)
                        && let Some(runtime) = &state.transport
                    {
                        runtime.disconnect_service(&service, peer.as_deref());
                    }
                }
                Ok(ServiceTransport {
                    overrides,
                    defaults,
                    effective,
                })
            })
        })
        .await
    }
}
