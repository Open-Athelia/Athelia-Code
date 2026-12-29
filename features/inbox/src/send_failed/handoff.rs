//! Handing one outbox write to the server writer at its row-commit handoff boundary.

use opencode_kit::client::Write;

use super::store::Forward;

/// The write of hand-off `handoff`, waiting for its row: on the lane already, making its request
/// while the row commits (natively), or to go once it has (a page, whose one thread can't wait).
/// None when the lane is gone.
pub(super) fn hand_over(writer: &rune::task::Queue<Write>, write: Write, handoff: u32) -> Option<Forward> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (gate, held) = std::sync::mpsc::sync_channel(1);
        writer.send(Write::Gated { gate: held, write: Box::new(write) }).ok()?;
        Some(Forward::Gate { gate, handoff })
    }
    #[cfg(target_arch = "wasm32")]
    Some(Forward::After { writer: writer.clone(), write: Box::new(write), handoff })
}
