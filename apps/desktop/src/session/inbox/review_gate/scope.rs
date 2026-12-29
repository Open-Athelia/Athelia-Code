//! Displayed-session/workspace scope and draft-anchor checks for the review gate.

use crate::{App, Route, Source};

use super::{Anchor, BoundProposal, Hold, Scope, digest};

/// Current displayed session/workspace binding. A session route always yields a scope, falling
/// back to empty directory/project fields only while the session record is not loaded yet.
pub(super) fn current_scope(app: &App) -> Option<Scope> {
    let Route::Session { id, .. } = &*app.route else {
        return None;
    };
    let info = app.session_untracked(id);
    Some(Scope {
        route: (*app.route).clone(),
        session_id: id.clone(),
        directory: info.map(|s| s.directory.as_str().to_owned()).unwrap_or_default(),
        project_id: info.map(|s| s.project.as_str().to_owned()).unwrap_or_default(),
    })
}

pub(super) fn proposal_matches_route(bound: &BoundProposal, scope: &Scope) -> bool {
    let Route::Session { server, id } = &scope.route else {
        return false;
    };
    if id != &bound.proposal.session_id || *server != bound.server {
        return false;
    }
    let workspace_known = !scope.directory.is_empty() || !scope.project_id.is_empty();
    bound.workspace.as_ref().is_none_or(|(directory, project)| {
        !workspace_known || (directory == &scope.directory && project == &scope.project_id)
    })
}

pub(super) fn proposal_matches_current(app: &App, bound: &BoundProposal) -> bool {
    current_scope(app).is_some_and(|scope| proposal_matches_route(bound, &scope))
}

pub(super) fn pending_comment_digest(app: &App, key: u64) -> Option<String> {
    let quotes = app.kernel.slots.try_untracked(&crate::quote::QUOTE)?;
    let position = quotes.items.iter().position(|item| item.key == key)?;
    let effective = quotes.quotes();
    let comment = effective.get(position)?;
    Some(digest::comment_digest(comment))
}

pub(super) fn anchor_current(app: &App, hold: &Hold) -> bool {
    match &hold.anchor {
        Anchor::Composer => digest::composer_digest(app) == hold.draft_digest,
        Anchor::Comment { key } => pending_comment_digest(app, *key).is_some_and(|value| value == hold.draft_digest),
    }
}

pub(super) fn release_ready(app: &App, hold: &Hold) -> bool {
    current_scope(app).is_some_and(|scope| scope == hold.scope) && anchor_current(app, hold)
}

pub(super) fn local_connection(app: &App) -> Option<String> {
    match &*app.source {
        Source::Live { server, .. } if server.is_local() => Some(server.base.clone()),
        _ => None,
    }
}

