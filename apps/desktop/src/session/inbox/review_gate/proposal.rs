//! Strict parser and canonical digest for a trusted host review proposal
//! (`athelia.ief.desktop-review-gate.v1`).
//!
//! The desktop accepts this shape only from the local live sidecar stream after the host-owned
//! plugin provenance check in `session::ief` succeeds. Unknown keys, over-cap values, malformed
//! digests, non-relative source paths and missing required fields reject the whole proposal; no
//! partial proposal, raw prompt/decision text, provider endpoint/body or credential is accepted.

use std::path::{Component, Path};

use serde::Serialize;
use serde_json::{Map, Value};

pub(crate) const SCHEMA: &str = "athelia.ief.desktop-review-gate.v1";

const MAX_ID: usize = 128;
const MAX_CHALLENGE: usize = 512;
const MAX_PATH: usize = 256;
const MAX_SOURCES: usize = 16;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

const PROPOSAL_KEYS: &[&str] = &[
    "schema",
    "sessionId",
    "turnId",
    "revision",
    "decisionDigest",
    "decisionRevision",
    "instructionDigest",
    "intentDigest",
    "route",
    "routerTurnId",
    "transactionTurnId",
    "approvalChallenge",
    "approvalChallengeDigest",
    "sourceIdentities",
    "transactionBaseline",
];

/// Validated immutable host proposal. Field order is the canonical digest order: the digest is
/// SHA-256 over the compact UTF-8 JSON serialization of this struct in declaration order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proposal {
    pub(crate) schema: String,
    pub(crate) session_id: String,
    pub(crate) turn_id: String,
    pub(crate) revision: u64,
    pub(crate) decision_digest: String,
    pub(crate) decision_revision: u64,
    pub(crate) instruction_digest: String,
    pub(crate) intent_digest: String,
    pub(crate) route: String,
    pub(crate) router_turn_id: String,
    pub(crate) transaction_turn_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) approval_challenge: Option<String>,
    pub(crate) approval_challenge_digest: String,
    pub(crate) source_identities: Vec<SourceIdentity>,
    pub(crate) transaction_baseline: TransactionBaseline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceIdentity {
    pub(crate) path: String,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TransactionBaseline {
    pub(crate) baseline_digest: String,
    pub(crate) virtual_document_sha256: String,
    pub(crate) snapshot_digest: String,
    pub(crate) workspace_revision: u64,
    pub(crate) workspace_content_hash: String,
    pub(crate) scope_digest: String,
    pub(crate) policy_digest: String,
    pub(crate) check_policy_digest: String,
    pub(crate) workspace_id: String,
    pub(crate) transaction_document_id: String,
}

impl Proposal {
    /// Parses one proposal value, rejecting unknown keys and any value outside the bounded
    /// contract. Nothing is retained when any field is invalid.
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        if obj.len() < PROPOSAL_KEYS.len() - 1 || obj.len() > PROPOSAL_KEYS.len() {
            return None;
        }
        if obj.keys().any(|key| !PROPOSAL_KEYS.contains(&key.as_str())) {
            return None;
        }
        for key in ["schema", "sessionId", "turnId", "revision", "decisionDigest", "decisionRevision",
            "instructionDigest", "intentDigest", "route", "routerTurnId", "transactionTurnId",
            "approvalChallengeDigest", "sourceIdentities", "transactionBaseline"]
        {
            if !obj.contains_key(key) {
                return None;
            }
        }
        let schema = obj.get("schema")?.as_str()?;
        if schema != SCHEMA {
            return None;
        }
        let session_id = token(obj.get("sessionId")?, MAX_ID)?;
        let turn_id = token(obj.get("turnId")?, MAX_ID)?;
        let revision = safe_int(obj.get("revision")?)?;
        let decision_digest = digest(obj.get("decisionDigest")?)?;
        let decision_revision = safe_int(obj.get("decisionRevision")?)?;
        let instruction_digest = digest(obj.get("instructionDigest")?)?;
        let intent_digest = digest(obj.get("intentDigest")?)?;
        let route = token(obj.get("route")?, MAX_ID)?;
        let router_turn_id = token(obj.get("routerTurnId")?, MAX_ID)?;
        let transaction_turn_id = token(obj.get("transactionTurnId")?, MAX_ID)?;
        let approval_challenge = match obj.get("approvalChallenge") {
            None => None,
            Some(value) => Some(token(value, MAX_CHALLENGE)?),
        };
        let approval_challenge_digest = digest(obj.get("approvalChallengeDigest")?)?;
        let source_identities = parse_sources(obj.get("sourceIdentities")?)?;
        let transaction_baseline = parse_baseline(obj.get("transactionBaseline")?)?;
        Some(Self {
            schema: schema.to_owned(),
            session_id,
            turn_id,
            revision,
            decision_digest,
            decision_revision,
            instruction_digest,
            intent_digest,
            route,
            router_turn_id,
            transaction_turn_id,
            approval_challenge,
            approval_challenge_digest,
            source_identities,
            transaction_baseline,
        })
    }

    /// Desktop-computed canonical digest of every immutable proposal field.
    pub(crate) fn digest(&self) -> String {
        match serde_json::to_vec(self) {
            Ok(bytes) => super::digest::sha256_hex(&bytes),
            Err(_) => String::new(),
        }
    }
}

fn parse_sources(value: &Value) -> Option<Vec<SourceIdentity>> {
    let entries = value.as_array()?;
    if entries.is_empty() || entries.len() > MAX_SOURCES {
        return None;
    }
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let obj = exact_object(entry, &["path", "bytes", "sha256"])?;
        let path = obj.get("path")?.as_str()?;
        if !relative_path(path) {
            return None;
        }
        if out.iter().any(|seen: &SourceIdentity| seen.path.as_str() == path) {
            return None;
        }
        let bytes = safe_int(obj.get("bytes")?)?;
        let sha256 = digest(obj.get("sha256")?)?;
        out.push(SourceIdentity { path: path.to_owned(), bytes, sha256 });
    }
    Some(out)
}

fn parse_baseline(value: &Value) -> Option<TransactionBaseline> {
    let obj = exact_object(value, &[
        "baselineDigest",
        "virtualDocumentSha256",
        "snapshotDigest",
        "workspaceRevision",
        "workspaceContentHash",
        "scopeDigest",
        "policyDigest",
        "checkPolicyDigest",
        "workspaceId",
        "transactionDocumentId",
    ])?;
    Some(TransactionBaseline {
        baseline_digest: digest(obj.get("baselineDigest")?)?,
        virtual_document_sha256: digest(obj.get("virtualDocumentSha256")?)?,
        snapshot_digest: digest(obj.get("snapshotDigest")?)?,
        workspace_revision: safe_int(obj.get("workspaceRevision")?)?,
        workspace_content_hash: digest(obj.get("workspaceContentHash")?)?,
        scope_digest: digest(obj.get("scopeDigest")?)?,
        policy_digest: digest(obj.get("policyDigest")?)?,
        check_policy_digest: digest(obj.get("checkPolicyDigest")?)?,
        workspace_id: token(obj.get("workspaceId")?, MAX_ID)?,
        transaction_document_id: token(obj.get("transactionDocumentId")?, MAX_ID)?,
    })
}

fn exact_object<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let obj = value.as_object()?;
    (obj.len() == keys.len() && keys.iter().all(|key| obj.contains_key(*key))).then_some(obj)
}

fn safe_int(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n <= MAX_SAFE_INTEGER)
}

/// Bounded opaque identifier/challenge token: ASCII letters, digits and the punctuation used by
/// the host binding/challenge grammars. No whitespace, quotes, control bytes or free text.
fn token(value: &Value, max: usize) -> Option<String> {
    let text = value.as_str()?;
    if text.is_empty() || text.len() > max {
        return None;
    }
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/' | b'+' | b'='))
        .then(|| text.to_owned())
}

/// Lowercase SHA-256 hex, optionally carrying a `sha256:` prefix.
fn digest(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let hex = text.strip_prefix("sha256:").unwrap_or(text);
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then(|| text.to_owned())
}

/// An authorized relative workspace path: no absolute root, drive/UNC prefix or `..` component.
fn relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_PATH || path.contains('\0') || path.contains(':') {
        return false;
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    let mut normal = 0usize;
    for component in Path::new(path).components() {
        match component {
            Component::Normal(_) => normal += 1,
            Component::CurDir => {}
            _ => return false,
        }
    }
    normal > 0
}
