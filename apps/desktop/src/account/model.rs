//! Native account data shown in Settings: a one-time browser device flow and the strictly
//! validated account/usage/limits projection returned by the trusted Athelia account endpoint.

#[derive(Clone, Debug)]
pub(super) enum PollOutcome {
    Pending,
    Approved { token: String },
    Denied,
    Expired,
    Invalid,
}

#[derive(Clone, Debug)]
pub(super) struct DeviceFlow {
    /// Canonical API issuer origin that started this flow.
    pub(super) origin: String,
    /// Canonical trusted web origin for the code-free verification page.
    pub(super) web_origin: String,
    pub(super) device_code: String,
    pub(super) user_code: String,
    /// Exact configured `<web_origin>/console?device=1`; never carries a code or credential.
    pub(super) verification_url: String,
    pub(super) expires_at_ms: i64,
    pub(super) interval_ms: i64,
}

/// The exact account/server binding for a saved credential and displayed profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CredentialIdentity {
    pub(super) origin: String,
    pub(super) user_id: String,
    pub(super) device_id: String,
}

#[derive(Clone, Debug)]
pub(super) struct CacheUsageView {
    /// `None` means upstream cache telemetry was unavailable; `Some(0.0)` is an explicit zero rate.
    pub(super) hit_rate: Option<f64>,
    pub(super) cached_input_tokens: u64,
    pub(super) eligible_input_tokens: u64,
    pub(super) covered_requests: u64,
    pub(super) eligible_requests: u64,
    pub(super) missing_telemetry_requests: u64,
    pub(super) input_coverage: Option<f64>,
}

/// Why the account is signed out, for clear navigation and card status labels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SignedOutReason {
    #[default]
    SignedOut,
    Expired,
    Revoked,
}

#[derive(Clone, Debug)]
pub(super) struct WindowView {
    pub(super) label: &'static str,
    pub(super) used: u64,
    pub(super) limit: u64,
    /// Epoch milliseconds from `/api/device/limits` `windows.*.resetsAt`.
    pub(super) resets_at_ms: i64,
    /// Optional verified earliest credit return time (`windows.fiveHour.nextCreditAt`, epoch ms).
    /// `None` when the server did not report a verified earliest expiry.
    pub(super) next_credit_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QuotaView {
    pub(super) ok: bool,
    pub(super) code: Option<String>,
    pub(super) reason: Option<String>,
    pub(super) resets_at_ms: Option<i64>,
    pub(super) window: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Profile {
    pub(super) identity: CredentialIdentity,
    pub(super) email: String,
    pub(super) plan_name: String,
    pub(super) plan_group: String,
    pub(super) device_name: String,
    pub(super) device_prefix: String,
    pub(super) billing_url: Option<String>,
    pub(super) settings_url: Option<String>,
    pub(super) usage_days: u64,
    pub(super) usage_requests: u64,
    pub(super) usage_total_tokens: u64,
    pub(super) usage_credits: u64,
    pub(super) usage_cost_usd: f64,
    pub(super) cache: CacheUsageView,
    pub(super) monthly_requests: u64,
    pub(super) monthly_tokens: u64,
    pub(super) requests_per_minute: u64,
    pub(super) max_concurrent: u64,
    pub(super) windows: Vec<WindowView>,
    pub(super) quota: QuotaView,
    pub(super) offers: super::offers::OffersView,
    #[allow(dead_code)]
    pub(super) refreshed_at_ms: i64,
}

impl Profile {
    pub(super) fn plan_label(&self) -> String {
        if self.plan_group.is_empty() {
            self.plan_name.clone()
        } else {
            format!("{} · {}", self.plan_name, self.plan_group)
        }
    }
}
