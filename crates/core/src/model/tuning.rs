use super::present;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Congestion {
    #[default]
    Auto,
    Cubic,
    Bbr3,
    Brutal,
}

/// TCP and relay carriers use the QUIC controllers that do not need a rate target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReliableCongestion {
    #[default]
    Auto,
    Cubic,
    Bbr3,
}

impl ReliableCongestion {
    fn resolve(self, default: Congestion) -> Self {
        match (self, default) {
            (Self::Auto, Congestion::Brutal | Congestion::Cubic) => Self::Cubic,
            (Self::Auto, _) => Self::Bbr3,
            (selected, _) => selected,
        }
    }

    fn profile(self) -> SendProfile {
        match self {
            Self::Cubic => SendProfile::Cubic,
            Self::Bbr3 | Self::Auto => SendProfile::Bbr3,
        }
    }
}

impl From<ReliableCongestion> for Congestion {
    fn from(value: ReliableCongestion) -> Self {
        match value {
            ReliableCongestion::Auto => Self::Auto,
            ReliableCongestion::Cubic => Self::Cubic,
            ReliableCongestion::Bbr3 => Self::Bbr3,
        }
    }
}

/// A zero window or bandwidth target selects automatic behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct TransportSettings {
    pub congestion: Congestion,
    pub tcp_congestion: ReliableCongestion,
    pub relay_congestion: ReliableCongestion,
    pub stream_window_mib: u32,
    pub receive_window_mib: u32,
    pub send_window_mib: u32,
    pub upload_mbps: u32,
    pub download_mbps: u32,
    pub loss_compensation: bool,
}

impl Default for TransportSettings {
    fn default() -> Self {
        Self {
            congestion: Congestion::Auto,
            tcp_congestion: ReliableCongestion::Auto,
            relay_congestion: ReliableCongestion::Auto,
            stream_window_mib: 0,
            receive_window_mib: 0,
            send_window_mib: 0,
            upload_mbps: 0,
            download_mbps: 0,
            loss_compensation: true,
        }
    }
}

/// Omitted fields keep their current values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateTransport {
    pub congestion: Option<Congestion>,
    pub tcp_congestion: Option<ReliableCongestion>,
    pub relay_congestion: Option<ReliableCongestion>,
    pub stream_window_mib: Option<u32>,
    pub receive_window_mib: Option<u32>,
    pub send_window_mib: Option<u32>,
    pub upload_mbps: Option<u32>,
    pub download_mbps: Option<u32>,
    pub loss_compensation: Option<bool>,
}

/// Effective sender settings for a single QUIC path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "congestion", rename_all = "snake_case")]
pub enum SendProfile {
    Cubic,
    Bbr3,
    Brutal {
        target_mbps: u32,
        loss_compensation: bool,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SenderProfiles {
    pub udp: SendProfile,
    pub tcp: SendProfile,
    pub relay: SendProfile,
}

impl TransportSettings {
    pub(crate) fn apply(&mut self, patch: UpdateTransport) {
        self.congestion = patch.congestion.unwrap_or(self.congestion);
        self.tcp_congestion = patch.tcp_congestion.unwrap_or(self.tcp_congestion);
        self.relay_congestion = patch.relay_congestion.unwrap_or(self.relay_congestion);
        self.stream_window_mib = patch.stream_window_mib.unwrap_or(self.stream_window_mib);
        self.receive_window_mib = patch.receive_window_mib.unwrap_or(self.receive_window_mib);
        self.send_window_mib = patch.send_window_mib.unwrap_or(self.send_window_mib);
        self.upload_mbps = patch.upload_mbps.unwrap_or(self.upload_mbps);
        self.download_mbps = patch.download_mbps.unwrap_or(self.download_mbps);
        self.loss_compensation = patch.loss_compensation.unwrap_or(self.loss_compensation);
    }

    pub(crate) fn resolved(self) -> Self {
        let mut settings = self.defaults();
        settings.tcp_congestion = self.tcp_congestion.resolve(settings.congestion);
        settings.relay_congestion = self.relay_congestion.resolve(settings.congestion);
        if settings.congestion != Congestion::Brutal {
            settings.upload_mbps = 0;
            settings.download_mbps = 0;
            settings.loss_compensation = false;
        }
        settings
    }

    pub(crate) fn defaults(mut self) -> Self {
        if self.congestion == Congestion::Auto {
            self.congestion = Congestion::Bbr3;
        }
        if self.stream_window_mib == 0 {
            self.stream_window_mib = 8;
        }
        if self.receive_window_mib == 0 {
            self.receive_window_mib = 32.max(self.stream_window_mib);
        }
        self.stream_window_mib = self.stream_window_mib.min(self.receive_window_mib);
        if self.send_window_mib == 0 {
            self.send_window_mib = 32;
        }
        self
    }

    pub(crate) fn negotiate(self, peer_download_mbps: u32) -> SenderProfiles {
        let target = match (self.upload_mbps, peer_download_mbps) {
            (0, rate) | (rate, 0) => rate,
            (a, b) => a.min(b),
        };
        let udp = match self.congestion {
            Congestion::Brutal if target > 0 => SendProfile::Brutal {
                target_mbps: target,
                loss_compensation: self.loss_compensation,
            },
            Congestion::Brutal | Congestion::Cubic => SendProfile::Cubic,
            Congestion::Auto | Congestion::Bbr3 => SendProfile::Bbr3,
        };
        SenderProfiles {
            udp,
            tcp: self.tcp_congestion.resolve(self.congestion).profile(),
            relay: self.relay_congestion.resolve(self.congestion).profile(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ServiceTuning {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub congestion: Option<Congestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tcp_congestion: Option<ReliableCongestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_congestion: Option<ReliableCongestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_mbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_mbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loss_compensation: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ServiceTransport {
    pub overrides: ServiceTuning,
    pub defaults: TransportSettings,
    pub effective: TransportSettings,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateServiceTuning {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub congestion: Option<Option<Congestion>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub tcp_congestion: Option<Option<ReliableCongestion>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub relay_congestion: Option<Option<ReliableCongestion>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub upload_mbps: Option<Option<u32>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub download_mbps: Option<Option<u32>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub loss_compensation: Option<Option<bool>>,
}

impl ServiceTuning {
    pub(crate) fn apply(self, update: UpdateServiceTuning) -> Self {
        Self {
            congestion: update.congestion.unwrap_or(self.congestion),
            tcp_congestion: update.tcp_congestion.unwrap_or(self.tcp_congestion),
            relay_congestion: update.relay_congestion.unwrap_or(self.relay_congestion),
            upload_mbps: update.upload_mbps.unwrap_or(self.upload_mbps),
            download_mbps: update.download_mbps.unwrap_or(self.download_mbps),
            loss_compensation: update.loss_compensation.unwrap_or(self.loss_compensation),
        }
    }

    pub(crate) fn resolve(self, defaults: TransportSettings) -> TransportSettings {
        TransportSettings {
            congestion: self.congestion.unwrap_or(defaults.congestion),
            tcp_congestion: self.tcp_congestion.unwrap_or(defaults.tcp_congestion),
            relay_congestion: self.relay_congestion.unwrap_or(defaults.relay_congestion),
            upload_mbps: self.upload_mbps.unwrap_or(defaults.upload_mbps),
            download_mbps: self.download_mbps.unwrap_or(defaults.download_mbps),
            loss_compensation: self.loss_compensation.unwrap_or(defaults.loss_compensation),
            ..defaults
        }
        .resolved()
    }
}
