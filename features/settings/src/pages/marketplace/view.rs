//! UI for Settings > Extensions > Marketplace: Discover / Installed / Updates and the trusted
//! install-descriptor review panel. Browse results are metadata only; installation happens only
//! after explicit approval of a separately fetched, versioned and hash-pinned descriptor.

use opencode_ui::focus::FocusExt;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::popup::PopupHost;
use opencode_ui::widgets;
use rune::{El, TextStyle, Tx, col, row, rule, text};
use rune_kit::{ButtonVariant, ControlSize};

use crate::host::SettingsHost;
use crate::pages::filter_field;
use crate::pages::select_cb;
use crate::pages::{LINE, NAME, NAME_REGULAR};

use super::install::InstalledItem;
use super::manage;
use super::model::{CATEGORY_OPTIONS, COMPATIBILITY_OPTIONS, ECOSYSTEM_OPTIONS, Entry, KIND_OPTIONS, LICENSE_OPTIONS, PAGE_SIZE, Sort};
use super::{review::review_panel, BrowseState, InstalledState, OperationState, State, Tab, UpdatesState};

const TAB_STYLE: TextStyle = TextStyle::new(13.0, 440.0).lh(16.0).tracking(-0.04);

pub fn header_action<H: SettingsHost + 'static>(_s: &H, p: &Pal) -> El {
    text("Read-only website API · v1").font(LINE).color(p.muted)
}

pub fn view<H: SettingsHost + PopupHost + 'static>(s: &H, p: &Pal) -> Vec<El> {
    let st = &s.settings_pages().extensions.marketplace;
    if st.review.is_some() {
        return vec![review_panel::<H>(s, p)];
    }
    let mut out = vec![sub_tabs::<H>(s, p)];
    match st.tab {
        Tab::Discover => out.extend(discover::<H>(s, p)),
        Tab::Installed => out.extend(installed::<H>(s, p)),
        Tab::Updates => out.extend(updates::<H>(s, p)),
    }
    out
}

fn sub_tabs<H: SettingsHost + 'static>(s: &H, p: &Pal) -> El {
    let on = s.settings_pages().extensions.marketplace.tab;
    let mut list = row().key("settings-marketplace-tabs").role("tablist").focus_group().w_full().gap(6.0).pb(8.0);
    for (tab, id, label) in [(Tab::Discover, "discover", "Discover"), (Tab::Installed, "installed", "Installed"), (Tab::Updates, "updates", "Updates")] {
        let picked = tab == on;
        let edge = if picked { p.border_muted } else { rune::Color::TRANSPARENT };
        let label_el = text(label).font(TAB_STYLE).color(if picked { p.text } else { p.muted });
        let label_el = if picked { label_el } else { label_el.group_color(p.text) };
        let mut pill = row()
            .key(format!("settings-marketplace-tab-{id}"))
            .role("tab")
            .label(label)
            .focusable(true)
            .focus_selected(picked)
            .focus_default(p)
            .hover_group_focus()
            .h(24.0)
            .center()
            .radius(6.0)
            .border(0.5, edge)
            .border_layout()
            .on_press(move |s: &mut H, tx: &mut Tx| {
                tx.instant();
                super::select_tab(s, tab);
            })
            .child(row().px(8.0).border(0.5, rune::Color::TRANSPARENT).border_layout().center().child(label_el));
        pill = if picked { pill.fill(p.layer3) } else { pill.hover(p.layer3) };
        list = list.child(pill);
    }
    list
}

fn options(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values.iter().map(|(id, label)| ((*id).to_owned(), (*label).to_owned())).collect()
}

pub(super) fn notice_el(p: &Pal, notice: &(String, bool)) -> El {
    let color = if notice.1 { p.warning } else { p.muted };
    text(notice.0.clone()).font(NAME_REGULAR).color(color).w_full().wrap()
}

pub(super) fn page_text(p: &Pal, value: String) -> El {
    text(value).font(NAME_REGULAR).color(p.muted).w_full().wrap()
}

fn source_summary(p: &Pal, st: &State) -> El {
    let mut parts: Vec<String> = Vec::new();
    if let Some(manifest) = &st.manifest {
        parts.push(format!("catalog {}", manifest.schema));
        parts.push(format!("generated {}", manifest.generated_at.as_deref().unwrap_or("unknown")));
        let sha = manifest.catalog_sha256.as_deref().unwrap_or("");
        parts.push(format!("sha256 {}", if sha.len() >= 12 { &sha[..12] } else if sha.is_empty() { "unknown" } else { sha }));
        let sources = manifest
            .sources
            .iter()
            .map(|source| {
                let link = source.link_text();
                if link.is_empty() {
                    format!("{} ({})", if source.name.is_empty() { &source.id } else { &source.name }, source.license)
                } else {
                    format!("{} ({}) {link}", if source.name.is_empty() { &source.id } else { &source.name }, source.license)
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        if !sources.is_empty() {
            parts.push(format!("{} source(s): {sources}", manifest.sources.len()));
        }
    } else {
        parts.push("catalog freshness loads with the first search".to_owned());
    }
    text(parts.join(" · ")).font(NAME_REGULAR).color(p.faint).w_full().wrap()
}

fn search_controls<H: SettingsHost + PopupHost + 'static>(s: &H, p: &Pal) -> El {
    let st = &s.settings_pages().extensions.marketplace;
    let search = filter_field::<H>(
        p,
        "marketplace-search",
        "Search metadata: keywords, package, repo, license, secret name",
        &st.query,
        |state| &mut state.extensions.marketplace.query,
    );
    let loading = matches!(st.browse, BrowseState::Loading { .. });
    let search_button = widgets::button("Search", ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .disabled(loading)
        .on_press(|s: &mut H, tx: &mut Tx| {
            tx.instant();
            super::search(s, 0);
        })
        .build(&kit(p))
        .key("settings-marketplace-search-button");
    let reload_button = widgets::button("Reload from server", ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .disabled(loading)
        .on_press(|s: &mut H, tx: &mut Tx| {
            tx.instant();
            super::reload_search(s);
        })
        .build(&kit(p))
        .key("settings-marketplace-reload");
    let kind = select_cb(
        s,
        p,
        "marketplace-kind",
        "Type",
        options(KIND_OPTIONS),
        &st.kind,
        |s, picked, tx| {
            tx.instant();
            s.settings_pages_mut().extensions.marketplace.kind = picked.to_owned();
            super::search(s, 0);
        },
    );
    let category = select_cb(
        s,
        p,
        "marketplace-category",
        "Category",
        options(CATEGORY_OPTIONS),
        &st.category,
        |s, picked, tx| {
            tx.instant();
            s.settings_pages_mut().extensions.marketplace.category = picked.to_owned();
            super::search(s, 0);
        },
    );
    let ecosystem = select_cb(
        s,
        p,
        "marketplace-ecosystem",
        "Ecosystem",
        options(ECOSYSTEM_OPTIONS),
        &st.ecosystem,
        |s, picked, tx| {
            tx.instant();
            s.settings_pages_mut().extensions.marketplace.ecosystem = picked.to_owned();
            super::search(s, 0);
        },
    );
    let compatibility = select_cb(
        s,
        p,
        "marketplace-compatibility",
        "Compatibility",
        options(COMPATIBILITY_OPTIONS),
        &st.compatibility,
        |s, picked, tx| {
            tx.instant();
            s.settings_pages_mut().extensions.marketplace.compatibility = picked.to_owned();
            super::search(s, 0);
        },
    );
    let license = select_cb(
        s,
        p,
        "marketplace-license",
        "License",
        options(LICENSE_OPTIONS),
        &st.license,
        |s, picked, tx| {
            tx.instant();
            s.settings_pages_mut().extensions.marketplace.license = picked.to_owned();
            super::search(s, 0);
        },
    );
    let sort_options: Vec<(String, String)> = [Sort::Relevance, Sort::Popularity, Sort::Date, Sort::Name]
        .into_iter()
        .map(|sort| (sort.id().to_owned(), sort.label().to_owned()))
        .collect();
    let sort = select_cb(
        s,
        p,
        "marketplace-sort",
        "Sort",
        sort_options,
        st.sort.id(),
        |s, picked, tx| {
            tx.instant();
            s.settings_pages_mut().extensions.marketplace.sort = Sort::parse(picked);
            super::search(s, 0);
        },
    );
    col()
        .key("settings-marketplace-controls")
        .w_full()
        .gap(12.0)
        .child(row().w_full().gap(8.0).center_y().child(col().grow(1.0).shrink().min_w(0.0).child(search)).child(search_button).child(reload_button))
        .child(row().w_full().gap(12.0).wrap().children([kind, category, ecosystem, compatibility, license, sort]))
        .child(
            text("Static deterministic discovery only: server-side lowercase token AND matching, exact filters and documented sorts; missing popularity/date are labeled and sort last. No AI search, embeddings, personalized ranking, inference, or install actions on browse endpoints.")
                .font(NAME_REGULAR)
                .color(p.faint)
                .w_full()
                .wrap(),
        )
}

fn entry_row<H: SettingsHost + 'static>(p: &Pal, entry: &Entry, last: bool) -> El {
    let meta = format!(
        "{} · {} · license {} · date {} · popularity {} · ecosystem {}",
        entry.kind_label(),
        entry.compatibility_text(),
        entry.license_text(),
        entry.date_text(),
        entry.popularity_text(),
        if entry.ecosystems().is_empty() { "unknown".to_owned() } else { entry.ecosystems().join(", ") },
    );
    let installable = entry.installable_kind().is_some();
    let detail_entry = entry.clone();
    let button_label = if installable { "Details & install" } else { "Details" };
    let button = widgets::button(button_label, ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            tx.instant();
            super::open_detail(s, detail_entry.clone());
        })
        .build(&kit(p))
        .key(format!("settings-marketplace-details-{}", entry.id));
    let details = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(text(entry.name.clone()).font(NAME).color(p.text).truncate())
        .child(text(meta).font(NAME_REGULAR).color(p.muted).w_full().wrap())
        .child(text(entry.summary.clone().unwrap_or_else(|| "No summary documented.".to_owned())).font(NAME_REGULAR).color(p.faint).w_full().wrap())
        .child(text(format!("source: {}", entry.source_text())).font(NAME_REGULAR).color(p.faint).w_full().wrap());
    let r = row().key(format!("settings-marketplace-row-{}", entry.id)).w_full().py(14.0).gap(14.0).items_start().child(details).child(button);
    if last { r } else { r.child(rule(0.5, p.border).pin(Some(0.0), None, Some(0.0), Some(0.0))) }
}

fn discover<H: SettingsHost + PopupHost + 'static>(s: &H, p: &Pal) -> Vec<El> {
    let st = &s.settings_pages().extensions.marketplace;
    let mut out = vec![search_controls::<H>(s, p), source_summary(p, st)];
    match &st.browse {
        BrowseState::Idle => out.push(page_text(p, "Marketplace metadata has not been loaded yet.".to_owned())),
        BrowseState::Loading { .. } => out.push(page_text(p, "Loading one bounded page from the read-only marketplace API...".to_owned())),
        BrowseState::Failed { message, .. } => {
            out.push(page_text(p, message.clone()));
            out.push(
                widgets::button("Retry", ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut H, tx: &mut Tx| {
                        tx.instant();
                        super::reload_search(s);
                    })
                    .build(&kit(p))
                    .key("settings-marketplace-retry"),
            );
        }
        BrowseState::Ready { query, result, cache_hit } => {
            let start = query.offset + 1;
            let end = query.offset + result.entries.len();
            let line = if result.total_matches == 0 {
                "No matching entries. Adjust the keywords or filters.".to_owned()
            } else if result.entries.is_empty() {
                format!("{} match(es), no entries on this page (offset {}).", result.total_matches, query.offset)
            } else {
                format!(
                    "{} match(es), showing {}-{} · sort {} · {} · {}",
                    result.total_matches,
                    start,
                    end,
                    query.sort.label(),
                    if *cache_hit { "session cache" } else { "fetched from server" },
                    result.sort_info_note()
                )
            };
            out.push(page_text(p, line));
            if result.entries.is_empty() {
                out.push(
                    widgets::button("Reset filters", ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut H, tx: &mut Tx| {
                            tx.instant();
                            super::reset_filters(s);
                        })
                        .build(&kit(p))
                        .key("settings-marketplace-reset"),
                );
            } else {
                let mut card = col().key("settings-marketplace-results").w_full().px(16.0).radius(8.0).fill(p.layer1).box_shadow(Pal::ring_in(p.border_muted));
                let count = result.entries.len();
                for (index, entry) in result.entries.iter().enumerate() {
                    card = card.child(entry_row::<H>(p, entry, index + 1 == count));
                }
                out.push(card);
                let previous = query.offset > 0;
                let next = result.has_more && result.next_offset.is_some();
                let mut pager = row().key("settings-marketplace-pager").w_full().gap(8.0).center_y();
                if previous {
                    pager = pager.child(
                        widgets::button("Previous", ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Regular)
                            .on_press(|s: &mut H, tx: &mut Tx| {
                                tx.instant();
                                let offset = s.settings_pages().extensions.marketplace.offset.saturating_sub(PAGE_SIZE);
                                super::search(s, offset);
                            })
                            .build(&kit(p))
                            .key("settings-marketplace-prev"),
                    );
                }
                if next {
                    pager = pager.child(
                        widgets::button("Next", ButtonVariant::GhostMuted)
                            .control_size(ControlSize::Regular)
                            .on_press(|s: &mut H, tx: &mut Tx| {
                                tx.instant();
                                let offset = s.settings_pages().extensions.marketplace.offset.saturating_add(PAGE_SIZE);
                                super::search(s, offset);
                            })
                            .build(&kit(p))
                            .key("settings-marketplace-next"),
                    );
                }
                if previous || next {
                    out.push(pager);
                }
            }
        }
    }
    out
}

fn installed<H: SettingsHost + 'static>(s: &H, p: &Pal) -> Vec<El> {
    let st = &s.settings_pages().extensions.marketplace;
    let mut out: Vec<El> = Vec::new();
    if let Some(notice) = &st.notice {
        out.push(notice_el(p, notice));
    }
    if let OperationState::Failed { message } = &st.operation {
        out.push(text(message.clone()).font(NAME_REGULAR).color(p.warning).w_full().wrap());
    }
    if let OperationState::Working { label, .. } = &st.operation {
        out.push(page_text(p, label.clone()));
    }
    match &st.installed {
        InstalledState::Unloaded | InstalledState::Loading { .. } => out.push(page_text(p, "Loading installed marketplace entries for the active workspace...".to_owned())),
        InstalledState::Failed { message } => {
            out.push(page_text(p, message.clone()));
            out.push(
                widgets::button("Retry", ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut H, tx: &mut Tx| {
                        tx.instant();
                        super::retry_installed(s);
                    })
                    .build(&kit(p))
                    .key("settings-marketplace-installed-retry"),
            );
        }
        InstalledState::Ready { items } => {
            if items.is_empty() {
                out.push(page_text(p, "No marketplace entries are installed in the active workspace. Installed items are scoped to the signed-in account and workspace.".to_owned()));
            } else {
                let mut card = col().key("settings-marketplace-installed-list").w_full().px(16.0).radius(8.0).fill(p.layer1).box_shadow(Pal::ring_in(p.border_muted));
                let count = items.len();
                for (index, item) in items.iter().enumerate() {
                    card = card.child(installed_row::<H>(s, p, item, index + 1 == count));
                }
                out.push(card);
            }
        }
    }
    out
}

fn installed_row<H: SettingsHost + 'static>(s: &H, p: &Pal, item: &InstalledItem, last: bool) -> El {
    let st = &s.settings_pages().extensions.marketplace;
    let working = st.operation.is_working();
    let missing = manage::missing_credentials(item);
    let creds = item
        .credentials
        .iter()
        .map(|credential| format!("{} ({})", credential.name, if credential.required { "required" } else { "optional" }))
        .collect::<Vec<_>>()
        .join(", ");
    let mut meta = format!(
        "v{} · {} · {} · capabilities: {} · store: {}",
        item.version,
        if item.kind == "mcp_server" { "MCP server" } else if item.kind == "skill" { "skill" } else { "OpenCode plugin" },
        if item.enabled { "enabled" } else { "disabled" },
        if item.capabilities.is_empty() { "none declared".to_owned() } else { item.capabilities.join(", ") },
        item.store_rel
    );
    if !item.credentials.is_empty() {
        meta.push_str(&format!(" · credentials (names only): {creds}"));
    }
    let mut details = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(text(item.name.clone()).font(NAME).color(p.text).truncate())
        .child(text(format!("listing {} · {}", item.listing_id, if item.enabled { "active in workspace config" } else { "kept disabled; files preserved" })).font(NAME_REGULAR).color(p.muted).w_full().wrap())
        .child(text(meta).font(NAME_REGULAR).color(p.faint).w_full().wrap());
    if !missing.is_empty() {
        details = details.child(
            text(format!("Missing required credentials: {} — set them in Secrets/environment; values are never stored in the catalog or install state.", missing.join(", ")))
                .font(NAME_REGULAR)
                .color(p.warning)
                .w_full()
                .wrap(),
        );
    }
    let listing_id = item.listing_id.clone();
    let enabled = item.enabled;
    let toggle = widgets::button(if enabled { "Disable" } else { "Enable" }, ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .disabled(working)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            tx.instant();
            super::set_enabled(s, &listing_id, !enabled);
        })
        .build(&kit(p))
        .key(format!("settings-marketplace-toggle-{}", item.listing_id));
    let confirming = st.uninstall_confirm.as_deref() == Some(item.listing_id.as_str());
    let remove_id = item.listing_id.clone();
    let remove_label = if confirming { "Confirm uninstall" } else { "Uninstall" };
    let remove = widgets::button(remove_label, ButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .disabled(working)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            tx.instant();
            if s.settings_pages().extensions.marketplace.uninstall_confirm.as_deref() == Some(remove_id.as_str()) {
                super::uninstall(s, &remove_id);
            } else {
                s.settings_pages_mut().extensions.marketplace.uninstall_confirm = Some(remove_id.clone());
            }
        })
        .build(&kit(p))
        .key(format!("settings-marketplace-uninstall-{}", item.listing_id));
    let cancel = confirming.then(|| {
        widgets::button("Cancel", ButtonVariant::GhostMuted)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut H, tx: &mut Tx| {
                tx.instant();
                s.settings_pages_mut().extensions.marketplace.uninstall_confirm = None;
            })
            .build(&kit(p))
            .key(format!("settings-marketplace-uninstall-cancel-{}", item.listing_id))
    });
    let r = row()
        .key(format!("settings-marketplace-installed-{}", item.listing_id))
        .w_full()
        .py(14.0)
        .gap(10.0)
        .items_start()
        .child(details)
        .child(row().gap(8.0).center_y().child(toggle).child(remove).children(cancel));
    if last { r } else { r.child(rule(0.5, p.border).pin(Some(0.0), None, Some(0.0), Some(0.0))) }
}

fn updates<H: SettingsHost + 'static>(s: &H, p: &Pal) -> Vec<El> {
    let st = &s.settings_pages().extensions.marketplace;
    let loading = matches!(st.updates, UpdatesState::Loading { .. });
    let mut out: Vec<El> = Vec::new();
    out.push(row().w_full().gap(12.0).center_y().child(
        widgets::button(if loading { "Checking..." } else { "Check for updates" }, ButtonVariant::GhostMuted)
            .control_size(ControlSize::Regular)
            .disabled(loading || st.operation.is_working())
            .on_press(|s: &mut H, tx: &mut Tx| {
                tx.instant();
                super::check_updates(s);
            })
            .build(&kit(p))
            .key("settings-marketplace-check-updates"),
    ));
    out.push(page_text(p, "Update checks read only the latest approved install descriptor for each installed entry. Installing an update always requires fresh approval and keeps the previous version on failure.".to_owned()));
    if let Some(notice) = &st.notice {
        out.push(notice_el(p, notice));
    }
    match &st.updates {
        UpdatesState::Idle => out.push(page_text(p, "Updates have not been checked in this session.".to_owned())),
        UpdatesState::Loading { .. } => out.push(page_text(p, "Checking the latest approved descriptors...".to_owned())),
        UpdatesState::Failed { message } => {
            out.push(page_text(p, message.clone()));
            out.push(
                widgets::button("Retry check", ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut H, tx: &mut Tx| {
                        tx.instant();
                        super::check_updates(s);
                    })
                    .build(&kit(p))
                    .key("settings-marketplace-updates-retry"),
            );
        }
        UpdatesState::Ready { checks } => {
            if checks.is_empty() {
                out.push(page_text(p, "No installed marketplace entries to check in this workspace.".to_owned()));
            } else {
                let mut card = col().key("settings-marketplace-updates-list").w_full().px(16.0).radius(8.0).fill(p.layer1).box_shadow(Pal::ring_in(p.border_muted));
                let count = checks.len();
                for (index, check) in checks.iter().enumerate() {
                    let (status_text, action) = match &check.status {
                        super::install::UpdateStatus::Available { latest_version, .. } => {
                            let c = check.clone();
                            let btn = widgets::button(format!("Review update to v{latest_version}"), ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Regular)
                                .on_press(move |s: &mut H, tx: &mut Tx| {
                                    tx.instant();
                                    super::review_update(s, &c);
                                })
                                .build(&kit(p))
                                .key(format!("settings-marketplace-review-update-{}", check.listing_id));
                            (format!("update available: v{} -> v{}", check.installed_version, latest_version), Some(btn))
                        }
                        super::install::UpdateStatus::UpToDate { latest_version } => (format!("up to date (v{latest_version})"), None),
                        super::install::UpdateStatus::Failed(message) => (format!("check failed: {message}"), None),
                    };
                    let row_el = row()
                        .key(format!("settings-marketplace-update-{}", check.listing_id))
                        .w_full()
                        .py(14.0)
                        .gap(12.0)
                        .items_start()
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(4.0)
                                .child(text(check.name.clone()).font(NAME).color(p.text).truncate())
                                .child(text(format!("{} · installed v{}", check.listing_id, check.installed_version)).font(NAME_REGULAR).color(p.muted).w_full().wrap())
                                .child(text(status_text).font(NAME_REGULAR).color(if matches!(&check.status, super::install::UpdateStatus::Failed(_)) { p.warning } else { p.faint }).w_full().wrap()),
                        )
                        .children(action);
                    let row_el = if index + 1 == count { row_el } else { row_el.child(rule(0.5, p.border).pin(Some(0.0), None, Some(0.0), Some(0.0))) };
                    card = card.child(row_el);
                }
                out.push(card);
            }
        }
    }
    out
}

