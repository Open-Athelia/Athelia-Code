//! Desktop-side review authorization record and sanitized pending projection.
//!
//! The record is a user-authorization binding only: it carries exact proposal/draft digests and
//! reviewed binding fields from the trusted host proposal, never raw prompt/decision text,
//! provider endpoint/body, credentials, lease or ledger state. Technology owns the governed send.

use serde::Serialize;

pub(super) const DECISION_SCHEMA: &str = "athelia.ief.desktop-review-decision.v1";

#[allow(dead_code)]
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthorizationRecord {
    pub(crate) schema: String,
    pub(crate) decision: String,
    pub(crate) submission_id: String,
    pub(crate) session_id: String,
    pub(crate) project_id: String,
    pub(crate) proposal_digest: String,
    pub(crate) draft_digest: String,
    pub(crate) turn_id: String,
    pub(crate) revision: u64,
    pub(crate) decision_digest: String,
    pub(crate) decision_revision: u64,
    pub(crate) instruction_digest: String,
    pub(crate) intent_digest: String,
    pub(crate) route: String,
    pub(crate) router_turn_id: String,
    pub(crate) transaction_turn_id: String,
    pub(crate) approval_challenge_digest: String,
}

impl AuthorizationRecord {
    pub(super) fn new(hold: &super::Hold, decision: &str) -> Self {
        Self {
            schema: DECISION_SCHEMA.to_owned(),
            decision: decision.to_owned(),
            submission_id: hold.submission_id.clone(),
            session_id: hold.scope.session_id.clone(),
            project_id: hold.scope.project_id.clone(),
            proposal_digest: hold.proposal_digest.clone(),
            draft_digest: hold.draft_digest.clone(),
            turn_id: hold.proposal.turn_id.clone(),
            revision: hold.proposal.revision,
            decision_digest: hold.proposal.decision_digest.clone(),
            decision_revision: hold.proposal.decision_revision,
            instruction_digest: hold.proposal.instruction_digest.clone(),
            intent_digest: hold.proposal.intent_digest.clone(),
            route: hold.proposal.route.clone(),
            router_turn_id: hold.proposal.router_turn_id.clone(),
            transaction_turn_id: hold.proposal.transaction_turn_id.clone(),
            approval_challenge_digest: hold.proposal.approval_challenge_digest.clone(),
        }
    }
}

/// Sanitized read-only projection for the native consent dialog: no prompt text, comment, secret,
/// path list or decision content. It carries only enough identity for the dialog to name the
/// pending submission when the user approves or denies it.
#[allow(dead_code)]
pub(crate) struct PendingReview {
    pub(crate) phase: &'static str,
    pub(crate) submission_id: Option<String>,
    pub(crate) session_id: String,
    pub(crate) proposal_digest: String,
    pub(crate) draft_digest: Option<String>,
    pub(crate) source_count: usize,
}
