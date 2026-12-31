//! Descriptor review panel and metadata details for the marketplace detail view.

use serde_json::Value;

use opencode_ui::palette::{Pal, kit};
use opencode_ui::popup::PopupHost;
use opencode_ui::widgets;
use rune::{El, Tx, col, row, text};
use rune_kit::{ButtonVariant, ControlSize};

use crate::host::SettingsHost;
use crate::pages::{BODY, NAME, NAME_REGULAR};

use super::install::InstalledState;
use super::model::Entry;
use super::view::{notice_el, page_text};
use super::{OperationState, ReviewAction, ReviewStatus};
pub(super) fn summary_line(p: &Pal, label: &str, value: &str) -> El {
    row()
        .w_full()
        .gap(10.0)
        .items_start()
        .shrink()
        .child(text(label.to_owned()).font(NAME_REGULAR).color(p.muted).w(112.0).shrink())
        .child(text(value.to_owned()).font(NAME_REGULAR).color(p.text).grow(1.0).shrink().min_w(0.0).wrap())
}


pub(super) fn compact_json(value: &Value) -> String {
    match value {
        Value::Null => "not documented".to_owned(),
        Value::String(s) => s.clone(),
        other => {
            let raw = serde_json::to_string(other).unwrap_or_default();
            if raw.chars().count() > 240 {
                format!("{}…", raw.chars().take(240).collect::<String>())
            } else {
                raw
            }
        }
    }
}


fn metadata_details(p: &Pal, entry: &Entry) -> El {
    let mut block = col().w_full().gap(6.0);
    block = block.child(summary_line(p, "Listing ID", &entry.id));
    block = block.child(summary_line(p, "Type", &entry.kind_label()));
    block = block.child(summary_line(p, "Compatibility", &entry.compatibility_text()));
    block = block.child(summary_line(p, "License", &entry.license_text()));
    block = block.child(summary_line(p, "Date", &format!("{} ({})", entry.date_text(), entry.date_status.as_deref().unwrap_or("missing"))));
    block = block.child(summary_line(p, "Popularity", &format!("{} ({})", entry.popularity_text(), entry.popularity_status.as_deref().unwrap_or("missing"))));
    if !entry.categories.is_empty() {
        block = block.child(summary_line(p, "Categories", &entry.categories.join(", ")));
    }
    if !entry.tags.is_empty() {
        block = block.child(summary_line(p, "Tags", &entry.tags.join(", ")));
    }
    if !entry.ecosystems().is_empty() {
        block = block.child(summary_line(p, "Ecosystems", &entry.ecosystems().join(", ")));
    }
    if let Some(package) = entry.primary_package() {
        let version = package.version.as_deref().or(entry.version.as_deref()).unwrap_or("version not documented");
        block = block.child(summary_line(p, "Package", &format!("{}:{} ({version})", package.ecosystem, package.name)));
    }
    if !entry.transport.is_empty() {
        block = block.child(summary_line(p, "Transport", &entry.transport.join(", ")));
    }
    if let Some(source) = entry.repo.as_deref().or(entry.homepage.as_deref()) {
        block = block.child(summary_line(p, "Source", source));
    }
    if !entry.secrets.is_empty() {
        let names = entry
            .secrets
            .iter()
            .map(|secret| format!("{} ({})", secret.name, if secret.required == Some(true) { "required" } else { "possible" }))
            .collect::<Vec<_>>()
            .join(", ");
        block = block.child(summary_line(p, "Secret names", &names));
    }
    if !entry.remotes.is_empty() {
        let remotes = entry
            .remotes
            .iter()
            .map(|remote| format!("{} {}", remote.transport.as_deref().unwrap_or("?"), remote.url.as_deref().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(" · ");
        block = block.child(summary_line(p, "Remote endpoints", &remotes));
    }
    if !entry.source_refs.is_empty() {
        let refs = entry
            .source_refs
            .iter()
            .map(|source| {
                let mut value = source.source.clone();
                if let Some(id) = &source.source_id {
                    value.push(':');
                    value.push_str(id);
                }
                if let Some(commit) = &source.commit {
                    value.push_str(&format!(" @ {}", commit.chars().take(12).collect::<String>()));
                } else if let Some(version) = &source.version {
                    value.push_str(&format!(" v{version}"));
                }
                let meta = [source.verification_level.as_deref(), source.risk_level.as_deref(), source.status.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("/");
                if !meta.is_empty() {
                    value.push_str(&format!(" [{meta}]"));
                }
                value
            })
            .collect::<Vec<_>>()
            .join(" · ");
        block = block.child(summary_line(p, "Sources", &refs));
    }
    if !entry.permissions.is_null() {
        block = block.child(summary_line(p, "Catalog permissions", &compact_json(&entry.permissions)));
    }
    if !entry.install_policy.is_null() {
        block = block.child(summary_line(p, "Catalog install policy", &compact_json(&entry.install_policy)));
    }
    block
}

pub(super) fn review_panel<H: SettingsHost + PopupHost + 'static>(s: &H, p: &Pal) -> El {
    let st = &s.settings_pages().extensions.marketplace;
    let Some(review) = &st.review else { return col() };
    let title = match review.action {
        ReviewAction::Install => format!("Review {} — {}", review.name, review.listing_id),
        ReviewAction::Update { installed_version } => format!("Review update — {} (installed v{})", review.name, installed_version),
    };
    let back = widgets::button("Back", ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut H, tx: &mut Tx| {
            tx.instant();
            super::close_detail(s);
        })
        .build(&kit(p))
        .key("settings-marketplace-review-back");
    let mut panel = col()
        .key("settings-marketplace-review")
        .w_full()
        .gap(12.0)
        .px(16.0)
        .py(14.0)
        .radius(8.0)
        .fill(p.layer1)
        .box_shadow(Pal::ring_in(p.border_muted))
        .child(row().w_full().gap(8.0).items_start().child(text(title).font(NAME).color(p.text).grow(1.0).shrink().min_w(0.0).wrap()).child(back));
    if let Some(entry) = &review.entry {
        if let Some(summary) = entry.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            panel = panel.child(text(summary.to_owned()).font(BODY).color(p.muted).w_full().wrap());
        }
        panel = panel.child(text("Catalog listing (untrusted metadata only; not proof of safety or endorsement)").font(NAME_REGULAR).color(p.faint).w_full().wrap());
        panel = panel.child(metadata_details(p, entry));
    }
    panel = panel.child(text("Trusted install descriptor (separate versioned registry object; pinned by the SHA-256 of the exact response bytes at approval)").font(NAME_REGULAR).color(p.faint).w_full().wrap());
    match &review.status {
        ReviewStatus::Loading => panel = panel.child(page_text(p, "Loading install descriptor...".to_owned())),
        ReviewStatus::Unavailable(message) => panel = panel.child(text(message.clone()).font(NAME_REGULAR).color(p.warning).w_full().wrap()),
        ReviewStatus::Ready { fetched, host_error, missing_credentials } => {
            let descriptor = &fetched.descriptor;
            panel = panel.child(summary_line(p, "Descriptor schema", &descriptor.schema));
            panel = panel.child(summary_line(p, "Descriptor sha256", &fetched.raw_sha256));
            panel = panel.child(summary_line(p, "Version", &format!("{} · {}", descriptor.version, descriptor.install.kind().label())));
            panel = panel.child(summary_line(p, "Publisher", &format!("{} ({})", descriptor.publisher.name, descriptor.publisher.id)));
            if let Some(summary) = descriptor.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                panel = panel.child(summary_line(p, "Descriptor summary", summary));
            }
            panel = panel.child(summary_line(p, "Immutable source", &format!("{} · {} bytes · sha256 {}", descriptor.source.url, descriptor.source.size, descriptor.source.sha256)));
            panel = panel.child(summary_line(p, "License", &format!("{} · {} · {} (sha256 {})", descriptor.license.spdx, descriptor.license.status, descriptor.license.file, descriptor.license.sha256)));
            let compat = &descriptor.compatibility;
            panel = panel.child(summary_line(
                p,
                "Compatibility",
                &format!(
                    "OS [{}] · arch [{}] · host [{}] · min app {} · runtimes [{}]",
                    compat.os.join(", "),
                    compat.arch.join(", "),
                    compat.hosts.join(", "),
                    compat.min_app_version,
                    compat.runtimes.join(", ")
                ),
            ));
            let caps = if descriptor.permissions.capabilities.is_empty() { "none declared".to_owned() } else { descriptor.permissions.capabilities.join(", ") };
            let notes = descriptor.permissions.notes.as_deref().unwrap_or("");
            panel = panel.child(summary_line(p, "Permissions", &format!("{} · {}{}", descriptor.permissions.status, caps, if notes.is_empty() { String::new() } else { format!(" · {notes}") })));
            let credentials = if descriptor.credentials.is_empty() {
                "none declared".to_owned()
            } else {
                descriptor
                    .credentials
                    .iter()
                    .map(|credential| {
                        let state = if missing_credentials.contains(&credential.name) {
                            "required, MISSING in environment"
                        } else if credential.required {
                            "required, present"
                        } else {
                            "optional"
                        };
                        format!("{} ({state}){}", credential.name, if credential.description.is_empty() { String::new() } else { format!(" — {}", credential.description) })
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            panel = panel.child(summary_line(p, "Credentials", &credentials));
            let dependencies = if descriptor.dependencies.is_empty() {
                "none".to_owned()
            } else {
                descriptor.dependencies.iter().map(|dep| format!("{}@{} ({})", dep.name, dep.version, dep.kind)).collect::<Vec<_>>().join("; ")
            };
            panel = panel.child(summary_line(p, "Dependencies", &dependencies));
            panel = panel.child(summary_line(p, "Recipe", &descriptor.install.recipe_label()));
            panel = panel.child(summary_line(p, "Scope", &format!("Active workspace only{}", s.active_session_directory().map(|d| format!(": {d}")).unwrap_or_else(|| " (workspace directory required)".to_owned()))));
            if let InstalledState::Ready { items } = &st.installed {
                if let Some(item) = items.iter().find(|item| item.listing_id == review.listing_id) {
                    panel = panel.child(summary_line(p, "Currently installed", &format!("v{} ({})", item.version, if item.enabled { "enabled" } else { "disabled" })));
                }
            }
            if let ReviewAction::Update { installed_version } = &review.action {
                panel = panel.child(text(format!("Renewed approval required: updating v{installed_version} to v{} replaces only managed files. On failure the previous version and config are restored; user-modified files block the update.", descriptor.version)).font(NAME_REGULAR).color(p.muted).w_full().wrap());
            }
            if !missing_credentials.is_empty() {
                panel = panel.child(
                    text(format!("Missing required credentials: {} — set them through Secrets/environment. Values are never stored in the catalog, descriptor or install state.", missing_credentials.join(", ")))
                        .font(NAME_REGULAR)
                        .color(p.warning)
                        .w_full()
                        .wrap(),
                );
            }
            if let Some(error) = host_error {
                panel = panel.child(text(format!("Cannot install this descriptor: {error}")).font(NAME_REGULAR).color(p.warning).w_full().wrap());
            } else {
                panel = panel.child(
                    text("Approval installs only after verification: descriptor hash, OS/arch/app/runtime compatibility, license file sha256, artifact size+sha256, safe archive paths, bundled dependencies, and workspace config merge. Secret values are never written; config uses {env:NAME} references.")
                        .font(NAME_REGULAR)
                        .color(p.faint)
                        .w_full()
                        .wrap(),
                );
            }
            let scope_ok = !s.marketplace_account_scope().trim().is_empty()
                && (s.active_session_directory().or_else(|| s.server_directory().map(str::to_owned)).is_some_and(|d| !d.trim().is_empty()));
            let working = st.operation.is_working();
            let approve_label = match review.action {
                ReviewAction::Install => format!("Approve & install v{}", descriptor.version),
                ReviewAction::Update { .. } => format!("Approve & update to v{}", descriptor.version),
            };
            let approve = widgets::button(approve_label, ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .disabled(host_error.is_some() || working || !scope_ok)
                .on_press(|s: &mut H, tx: &mut Tx| {
                    tx.instant();
                    super::approve_install(s, tx);
                })
                .build(&kit(p))
                .key("settings-marketplace-approve");
            panel = panel.child(approve);
            if !scope_ok {
                panel = panel.child(text("Installing requires a signed-in Athelia account and a local workspace.".to_owned()).font(NAME_REGULAR).color(p.warning).w_full().wrap());
            }
        }
    }
    if let OperationState::Working { label, .. } = &st.operation {
        panel = panel.child(text(label.clone()).font(NAME_REGULAR).color(p.muted).w_full().wrap());
    }
    if let OperationState::Failed { message } = &st.operation {
        panel = panel.child(text(format!("Operation failed: {message}")).font(NAME_REGULAR).color(p.warning).w_full().wrap());
    }
    if let Some(notice) = &st.notice {
        panel = panel.child(notice_el(p, notice));
    }
    panel
}
