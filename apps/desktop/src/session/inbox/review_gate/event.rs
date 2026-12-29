//! Events, effects and reasons for the pre-outbox review gate state machine.

use super::record::AuthorizationRecord;
use super::{BoundProposal, Hold, ReleasePlan};

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InvalidReason {
    Revised,
    ContextChanged,
    Denied,
    Cancelled,
    StreamReset,
    ReleaseRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    Invalidated,
}

pub(crate) enum Event {
    Offer { bound: Box<BoundProposal> },
    Hold { hold: Box<Hold> },
    Approve { submission_id: String },
    Deny { submission_id: String },
    Revised,
    Cancel,
    ContextChanged,
    StreamReset,
    Withdraw { session_id: String },
    SessionRemoved { session_id: String },
    Dispose,
    ReleaseRejected { submission_id: String },
    /// Leave a finished/invalidated hold and resume ordinary sending on the next explicit send.
    Resume,
}

pub(crate) enum Effect {
    Held,
    Notice(Notice),
    Decision(Box<AuthorizationRecord>),
    Release(Box<ReleasePlan>),
}
