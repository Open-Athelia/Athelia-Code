//! Sanitized work-activity projection: the shared read-only seam between real desktop session
//! events/transcript records and a future authenticated website console.
//!
//! `project` is pure over the app's real transcript (`Transcript` keyed by session) and the real
//! pending permission list. It never reads or emits prompt text, tool arguments, shell commands,
//! output, file paths, file contents, secrets or workspace directories: only opaque item ids,
//! categorical kinds/phases, an exit code, a file count, a real duration when both timestamps
//! exist, approval pending state and a failure flag. T020/H007 alignment: the native session id is
//! `ses_` plus token characters, native opaque ids are kept only when path-free/token-safe and not
//! in an adapter-reserved namespace, and file counts are bounded to 64. A future console endpoint
//! must require the existing Athelia session/API-key ownership checks before returning this shape;
//! this module opens no network path and exposes nothing by itself.

use serde::{Deserialize, Serialize};

use opencode_kit::model::{Message, Part, Pending, ToolPart, ToolStatus};

use crate::App;

pub(crate) const WORK_ACTIVITY_SCHEMA: &str = "athelia.work-activity.v1";
const MAX_ITEMS: usize = 64;
const MAX_FILE_COUNT: usize = 64;
const MAX_ID_LEN: usize = 128;
/// Adapter-reserved namespaces (T019); native desktop IDs must not collide with IEF-derived IDs.
const RESERVED_ID_PREFIXES: [&str; 4] = ["ief:", "ief-tool:", "ief-check:", "ief-recovery:"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActivityProjection {
    pub(crate) schema: String,
    pub(crate) session_id: String,
    pub(crate) items: Vec<ActivityItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActivityItem {
    /// Opaque stable tool/permission/assistant id. Never a path, command or content value.
    pub(crate) id: String,
    pub(crate) kind: ActivityKind,
    pub(crate) phase: ActivityPhase,
    pub(crate) tool: ActivityTool,
    pub(crate) exit_code: Option<i32>,
    pub(crate) approval: ApprovalState,
    pub(crate) failure: bool,
    pub(crate) file_count: usize,
    pub(crate) duration_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ActivityKind {
    ShellStarted,
    ShellEnded,
    FileCreated,
    FileEdited,
    FileOpened,
    ApprovalAsked,
    Failure,
    Tool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ActivityPhase {
    Started,
    Running,
    Completed,
    Failed,
    Waiting,
    /// The operation settled without a reported outcome (for example a completed shell call with
    /// no exit code). Never treated as success. The single display schema has exactly six phases;
    /// adapter-origin skipped/blocked/unavailable states map to `unknown`, never success.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ActivityTool {
    Shell,
    File,
    Approval,
    Execution,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ApprovalState {
    None,
    Pending,
}

fn token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
}

/// T020/H007 native opaque item id: path-free token `[A-Za-z0-9][A-Za-z0-9._:-]{0,127}` and not
/// in an adapter-reserved namespace. Invalid ids are omitted rather than emitted or rewritten.
fn native_id_ok(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_ID_LEN || !id.as_bytes()[0].is_ascii_alphanumeric() {
        return false;
    }
    if !id.bytes().all(token_byte) {
        return false;
    }
    !RESERVED_ID_PREFIXES.iter().any(|prefix| id.starts_with(prefix))
}

/// T020/H007 native OpenCode session id `ses_` plus 1..=124 token characters, never a path.
fn session_id_ok(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|rest| !rest.is_empty() && rest.len() <= 124 && rest.bytes().all(token_byte))
}

struct RawItem<'a> {
    id: &'a str,
    tool: &'a ToolPart,
    start: Option<i64>,
    step_completed: Option<i64>,
}

/// Projects the current turn of `session_id` from real transcript tool records and real pending
/// permission requests into the bounded, sanitized website-console shape. Returns `None` when the
/// session transcript is absent, mismatched or has no current turn, or when the turn holds no
/// activity; nothing synthetic is emitted to fill an empty result.
pub(crate) fn project(app: &App, session_id: &str) -> Option<ActivityProjection> {
    if !session_id_ok(session_id) {
        return None;
    }
    let transcript = app.transcripts.get(session_id)?;
    if transcript.session.as_str() != session_id {
        return None;
    }
    let start = transcript
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))?;
    let Message::User { id, .. } = &transcript.messages[start] else {
        return None;
    };
    if id.trim().is_empty() {
        return None;
    }

    let mut raw: Vec<RawItem<'_>> = Vec::new();
    let mut raw_index: rustc_hash::FxHashMap<&str, usize> = rustc_hash::FxHashMap::default();
    let mut failure_ids: Vec<String> = Vec::new();
    for msg in &transcript.messages[start + 1..] {
        let Message::Assistant(assistant) = msg else {
            continue;
        };
        if assistant.has_error() && !assistant.id.is_empty() {
            let failure_id = format!("failure:{}", assistant.id);
            if native_id_ok(&failure_id) {
                failure_ids.push(failure_id);
            }
        }
        for part in assistant.parts.iter() {
            let Part::Tool(tool) = part else {
                continue;
            };
            let tool: &ToolPart = tool;
            let tool_id: &str = tool.id.as_ref();
            if !native_id_ok(tool_id) {
                continue;
            }
            let summary = tool.payload.summary();
            let item_start = summary.ran().or((assistant.created > 0).then_some(assistant.created));
            if let Some(&index) = raw_index.get(tool_id) {
                let entry = &mut raw[index];
                entry.tool = tool;
                entry.start = item_start;
                entry.step_completed = assistant.completed.get();
            } else {
                raw_index.insert(tool_id, raw.len());
                raw.push(RawItem {
                    id: tool_id,
                    tool,
                    start: item_start,
                    step_completed: assistant.completed.get(),
                });
            }
        }
    }

    let mut items: Vec<ActivityItem> = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let next_start = raw.get(index + 1).and_then(|next| next.start);
        let end = match (item.start, next_start, item.step_completed) {
            (Some(s), Some(n), _) if n >= s => Some(n),
            (Some(s), _, Some(c)) if c >= s => Some(c),
            _ => None,
        };
        let duration_ms = item.start.zip(end).map(|(s, e)| (e - s).max(0)).filter(|ms| *ms > 0);
        items.push(classify_tool(item.id, item.tool, duration_ms));
    }
    for id in failure_ids {
        items.push(ActivityItem {
            id,
            kind: ActivityKind::Failure,
            phase: ActivityPhase::Failed,
            tool: ActivityTool::Execution,
            exit_code: None,
            approval: ApprovalState::None,
            failure: true,
            file_count: 0,
            duration_ms: None,
        });
    }
    for pending in app.pending.iter() {
        let Pending::Permission { id, session, .. } = pending else {
            continue;
        };
        if session.as_str() != session_id || id.trim().is_empty() {
            continue;
        }
        let approval_id = format!("approval:{id}");
        if !native_id_ok(&approval_id) {
            continue;
        }
        items.push(ActivityItem {
            id: approval_id,
            kind: ActivityKind::ApprovalAsked,
            phase: ActivityPhase::Waiting,
            tool: ActivityTool::Approval,
            exit_code: None,
            approval: ApprovalState::Pending,
            failure: false,
            file_count: 0,
            duration_ms: None,
        });
    }
    if items.len() > MAX_ITEMS {
        items.drain(..items.len() - MAX_ITEMS);
    }
    if items.is_empty() {
        return None;
    }
    Some(ActivityProjection {
        schema: WORK_ACTIVITY_SCHEMA.to_owned(),
        session_id: session_id.to_owned(),
        items,
    })
}

fn classify_tool(id: &str, tool: &ToolPart, duration_ms: Option<i64>) -> ActivityItem {
    let name = tool.name.as_str();
    let summary = tool.payload.summary();
    let failed_status = tool.status == ToolStatus::Error;
    let pending = matches!(tool.status, ToolStatus::Pending | ToolStatus::Running);
    if matches!(name, "shell" | "bash") {
        let raw_exit = summary.exit();
        let exit_code = raw_exit.and_then(|code| i32::try_from(code).ok());
        let failure = failed_status
            || summary.timeout
            || summary.interrupted
            || raw_exit.is_some_and(|code| code != 0)
            || matches!(summary.meta_status(), Some("timeout" | "killed"))
            || summary.error().is_some();
        let phase = if failure {
            ActivityPhase::Failed
        } else if pending {
            if tool.status == ToolStatus::Running { ActivityPhase::Running } else { ActivityPhase::Started }
        } else if raw_exit.is_some() {
            ActivityPhase::Completed
        } else {
            ActivityPhase::Unknown
        };
        return ActivityItem {
            id: id.to_owned(),
            kind: if pending { ActivityKind::ShellStarted } else { ActivityKind::ShellEnded },
            phase,
            tool: ActivityTool::Shell,
            exit_code,
            approval: ApprovalState::None,
            failure,
            file_count: 0,
            duration_ms,
        };
    }
    let file_kind = match name {
        "write" => Some(ActivityKind::FileCreated),
        "edit" | "multiedit" | "patch" | "apply_patch" | "notebook_edit" => Some(ActivityKind::FileEdited),
        "read" => Some(ActivityKind::FileOpened),
        _ => None,
    };
    if let Some(kind) = file_kind {
        let mut unique_files: Vec<&str> = Vec::new();
        for file in summary.files() {
            let path: &str = &file.file;
            if !path.is_empty() && !unique_files.contains(&path) {
                unique_files.push(path);
            }
        }
        let file_count = if !unique_files.is_empty() {
            unique_files.len().min(MAX_FILE_COUNT)
        } else if summary.input.raw_file_or_path().is_some() {
            1
        } else {
            0
        };
        let failure = failed_status || summary.error().is_some();
        let phase = if failure {
            ActivityPhase::Failed
        } else if pending {
            if tool.status == ToolStatus::Running { ActivityPhase::Running } else { ActivityPhase::Started }
        } else {
            ActivityPhase::Completed
        };
        return ActivityItem {
            id: id.to_owned(),
            kind,
            phase,
            tool: ActivityTool::File,
            exit_code: None,
            approval: ApprovalState::None,
            failure,
            file_count,
            duration_ms,
        };
    }
    let failure = failed_status || summary.error().is_some();
    let phase = if failure {
        ActivityPhase::Failed
    } else if pending {
        if tool.status == ToolStatus::Running { ActivityPhase::Running } else { ActivityPhase::Started }
    } else {
        ActivityPhase::Completed
    };
    ActivityItem {
        id: id.to_owned(),
        kind: ActivityKind::Tool,
        phase,
        tool: ActivityTool::Other,
        exit_code: None,
        approval: ApprovalState::None,
        failure,
        file_count: 0,
        duration_ms,
    }
}


