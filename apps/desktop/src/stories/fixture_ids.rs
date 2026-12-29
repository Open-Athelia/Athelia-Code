//! Ids in `assets/fixture.json` that stories, gates and tests name.

#![cfg_attr(not(feature = "stories"), allow(dead_code))]

pub const MAIN: &str = "ses_demo_c04e1e1c4d077e91bd5";
pub const CHILD: &str = "ses_demo_799bd0533638a2dc6a0";
pub const THIRD: &str = "ses_demo_b452450f703c8e1c121";
pub const SIXTH: &str = "ses_demo_3bde407d9ed707b7008";
/// Kiln's tour of the tools: one call of every kind, and two that failed (`tools-*` scenes).
pub const TOUR: &str = "ses_demo_bcb2246c6c55fae3301";
/// The main session's first prompt.
pub const PROMPT: &str = "msg_001a162c32a80001fixture00";
/// The main session's last prompt.
pub const LAST_PROMPT: &str = "msg_001a162cb67e0006fixture00";
/// The row key of the main session's reply with the watchdog's code.
pub const REPLY_ROW: &str = "t-msg_001a162c36130003fixture00-0";
