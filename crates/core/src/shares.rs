//! A link grants access to one service. Claiming it does not establish a trusted pairing.
use crate::RemoteService;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShareDuration {
    Hour,
    #[default]
    Day,
    Week,
    Permanent,
}

impl ShareDuration {
    pub(crate) fn deadlines(self, created_at: i64) -> (i64, Option<i64>) {
        const HOUR: i64 = 3_600_000;
        let hours = match self {
            Self::Hour => 1,
            Self::Day => 24,
            Self::Week => 7 * 24,
            Self::Permanent => return (created_at + 24 * HOUR, None),
        };
        let deadline = created_at + hours * HOUR;
        (deadline, Some(deadline))
    }
}

fn one_device() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateShareLink {
    pub service_id: String,
    pub target_generation: i64,
    #[serde(default = "one_device")]
    #[schema(default = 1, minimum = 1)]
    pub max_devices: u32,
    #[serde(default)]
    pub duration: ShareDuration,
    #[serde(default)]
    pub lan: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreatedShareLink {
    pub link: ShareLink,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct ShareLink {
    pub id: String,
    pub service_id: String,
    pub service_name: String,
    pub max_devices: u32,
    pub created_at: i64,
    pub claim_until: i64,
    pub expires_at: Option<i64>,
    pub closed: bool,
    pub ended: bool,
    #[sqlx(skip)]
    pub claims: Vec<ShareClaim>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct ShareClaim {
    pub peer_id: String,
    pub name: String,
    pub claimed_at: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ShareOffer {
    pub service: RemoteService,
    pub provider_name: String,
    pub already_authorized: bool,
}
