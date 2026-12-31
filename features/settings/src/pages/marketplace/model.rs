//! Browse data models and static query definitions for the marketplace
//! (read-only website contract `athelia.marketplace.catalog.v1` / `search-result.v1`).
//!
//! Discovery is static and deterministic: the server performs lowercase token AND search and
//! exact filters; this client only builds bounded queries, validates the declared schema/echo,
//! and renders explicit missing-data labels. Nothing here executes, installs, or trusts a feed.

use serde::Deserialize;
use serde_json::Value;

pub const CATALOG_SCHEMA: &str = "athelia.marketplace.catalog.v1";
pub const SEARCH_SCHEMA: &str = "athelia.marketplace.search-result.v1";
pub const PAGE_SIZE: usize = 20;
pub const MAX_PAGE_SIZE: usize = 50;
pub const MAX_QUERY_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Relevance,
    Popularity,
    Date,
    Name,
}

impl Sort {
    pub fn id(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Popularity => "popularity",
            Self::Date => "date",
            Self::Name => "name",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Relevance => "Relevance",
            Self::Popularity => "Popularity (unknown last)",
            Self::Date => "Date (unknown last)",
            Self::Name => "Name",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "popularity" => Self::Popularity,
            "date" => Self::Date,
            "name" => Self::Name,
            _ => Self::Relevance,
        }
    }
}

/// The three installable marketplace entry types. DSH/Pi/unknown kinds are never installable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    McpServer,
    Skill,
    OpenCodePlugin,
}

impl InstallKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::McpServer => "mcp_server",
            Self::Skill => "skill",
            Self::OpenCodePlugin => "opencode_plugin",
        }
    }

    pub fn compatibility(self) -> &'static str {
        match self {
            Self::McpServer => "portable_mcp",
            Self::Skill => "opencode_skill",
            Self::OpenCodePlugin => "opencode_plugin",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::McpServer => "MCP server",
            Self::Skill => "Skill",
            Self::OpenCodePlugin => "OpenCode plugin",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mcp_server" => Some(Self::McpServer),
            "skill" => Some(Self::Skill),
            "opencode_plugin" => Some(Self::OpenCodePlugin),
            _ => None,
        }
    }
}

/// Static, normalized browse query. Unknown/unsupported values are trimmed and bounded here;
/// the API client rejects values the server does not echo back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub q: String,
    pub kind: String,
    pub category: String,
    pub ecosystem: String,
    pub compatibility: String,
    pub license: String,
    pub sort: Sort,
    pub offset: usize,
    pub limit: usize,
}

impl Query {
    pub fn normalized(mut self) -> Self {
        self.q = self.q.trim().chars().take(MAX_QUERY_CHARS).collect();
        self.kind = self.kind.trim().to_ascii_lowercase();
        self.category = self.category.trim().to_ascii_lowercase();
        self.ecosystem = self.ecosystem.trim().to_ascii_lowercase();
        self.compatibility = self.compatibility.trim().to_ascii_lowercase();
        self.license = self.license.trim().to_ascii_lowercase();
        self.limit = if self.limit == 0 { PAGE_SIZE } else { self.limit.min(MAX_PAGE_SIZE) };
        if self.offset > 1_000_000 {
            self.offset = 1_000_000;
        }
        self
    }

    pub fn cache_key(&self, origin: &str) -> String {
        format!(
            "{origin}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.q.to_lowercase(),
            self.kind,
            self.category,
            self.ecosystem,
            self.compatibility,
            self.license,
            self.sort.id(),
            self.offset,
            self.limit
        )
    }

    pub fn has_filters(&self) -> bool {
        !self.q.is_empty()
            || !self.kind.is_empty()
            || !self.category.is_empty()
            || !self.ecosystem.is_empty()
            || !self.compatibility.is_empty()
            || !self.license.is_empty()
    }
}

pub const KIND_OPTIONS: &[(&str, &str)] = &[
    ("", "All entry types"),
    ("mcp_server", "MCP servers"),
    ("skill", "Skills"),
    ("opencode_plugin", "OpenCode plugins"),
    ("dsh_plugin", "DSH plugins (unsupported)"),
];

pub const COMPATIBILITY_OPTIONS: &[(&str, &str)] = &[
    ("", "Any compatibility"),
    ("portable_mcp", "Portable MCP"),
    ("opencode_skill", "OpenCode skill"),
    ("opencode_plugin", "OpenCode plugin"),
    ("dsh_only_incompatible", "DSH-only (incompatible)"),
    ("pi_only_incompatible", "Pi-only (incompatible)"),
];

pub const ECOSYSTEM_OPTIONS: &[(&str, &str)] = &[
    ("", "Any ecosystem"),
    ("npm", "npm"),
    ("pypi", "PyPI"),
    ("oci", "OCI image"),
    ("nuget", "NuGet"),
    ("maven", "Maven"),
    ("github", "GitHub"),
    ("git", "Git"),
];

pub const LICENSE_OPTIONS: &[(&str, &str)] = &[
    ("", "Any license metadata"),
    ("known", "License documented"),
    ("unknown", "License not documented"),
];

pub const CATEGORY_OPTIONS: &[(&str, &str)] = &[
    ("", "All categories"),
    ("mcp", "MCP"),
    ("agents", "Agents"),
    ("ai", "AI"),
    ("browser", "Browser"),
    ("data", "Data"),
    ("development", "Development"),
    ("infrastructure", "Infrastructure"),
    ("integrations", "Integrations"),
    ("interface", "Interface"),
    ("knowledge", "Knowledge"),
    ("management", "Management"),
    ("misc", "Misc"),
    ("remote", "Remote"),
    ("search", "Search"),
    ("security", "Security"),
    ("tools", "Tools"),
    ("vision", "Vision"),
];

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SourceInfo {
    pub id: String,
    pub name: String,
    pub license: String,
    pub attribution: String,
    pub url: Option<String>,
    pub urls: Vec<String>,
    pub repo: Option<String>,
}

impl SourceInfo {
    pub fn link_text(&self) -> &str {
        self.url
            .as_deref()
            .or_else(|| self.repo.as_deref())
            .or_else(|| self.urls.first().map(String::as_str))
            .unwrap_or("")
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub schema: String,
    pub generated_at: Option<String>,
    pub catalog_sha256: Option<String>,
    pub counts: Value,
    pub categories: Vec<String>,
    pub sources: Vec<SourceInfo>,
    pub policy: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PackageRef {
    pub ecosystem: String,
    pub name: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RemoteHeader {
    pub name: String,
    pub is_secret: Option<bool>,
    pub required: Option<bool>,
    pub documented: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RemoteInfo {
    pub transport: Option<String>,
    pub url: Option<String>,
    pub headers: Vec<RemoteHeader>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SecretInfo {
    pub kind: Option<String>,
    pub name: String,
    pub required: Option<bool>,
    pub documented_as: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SourceRef {
    pub source: String,
    pub source_id: Option<String>,
    pub version: Option<String>,
    pub commit: Option<String>,
    pub verification_level: Option<String>,
    pub risk_level: Option<String>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub compatibility: String,
    pub compatibility_label: Option<String>,
    pub portable: bool,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub summary: Option<String>,
    pub repo: Option<String>,
    pub homepage: Option<String>,
    pub package: Option<PackageRef>,
    pub packages: Vec<PackageRef>,
    pub version: Option<String>,
    pub transport: Vec<String>,
    pub remotes: Vec<RemoteInfo>,
    pub license: Value,
    pub license_label: Option<String>,
    pub permissions: Value,
    pub secrets: Vec<SecretInfo>,
    pub popularity: Option<f64>,
    pub popularity_status: Option<String>,
    pub date: Option<String>,
    pub date_status: Option<String>,
    pub date_source: Option<String>,
    pub source_refs: Vec<SourceRef>,
    pub source_labels: Vec<String>,
    pub ecosystems: Vec<String>,
    pub install_eligible: Option<bool>,
    pub browse_only: Option<bool>,
    pub install_policy: Value,
    pub _relevance: Option<f64>,
}

impl Entry {
    /// `Some(kind)` only when the catalog entry matches a supported install descriptor
    /// kind/compatibility and is not browse-only. OpenCode plugin listings may report
    /// `portable:false` (host-specific plugins) and remain candidates; DSH, Pi and unknown
    /// entries stay metadata-only and are refused before any descriptor fetch or download.
    pub fn installable_kind(&self) -> Option<InstallKind> {
        let kind = InstallKind::parse(&self.kind)?;
        if self.browse_only == Some(true) || !self.compatibility.eq_ignore_ascii_case(kind.compatibility()) {
            return None;
        }
        if kind != InstallKind::OpenCodePlugin && !self.portable {
            return None;
        }
        Some(kind)
    }

    pub fn kind_label(&self) -> String {
        match self.installable_kind() {
            Some(kind) => kind.label().to_owned(),
            None if self.kind == "dsh_plugin" || self.compatibility == "dsh_only_incompatible" => "DSH plugin (unsupported, metadata only)".to_owned(),
            None if self.compatibility == "pi_only_incompatible" => "Pi entry (unsupported, metadata only)".to_owned(),
            None => format!("{} (not installable)", if self.kind.is_empty() { "unknown" } else { &self.kind }),
        }
    }

    pub fn compatibility_text(&self) -> String {
        match self.compatibility_label.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(label) => label.to_owned(),
            None => self.compatibility.clone(),
        }
    }

    pub fn ecosystems(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |value: &str| {
            let value = value.trim().to_ascii_lowercase();
            if !value.is_empty() && !out.contains(&value) {
                out.push(value);
            }
        };
        for ecosystem in &self.ecosystems {
            push(ecosystem);
        }
        if let Some(package) = &self.package {
            push(&package.ecosystem);
        }
        for package in &self.packages {
            push(&package.ecosystem);
        }
        out
    }

    pub fn primary_package(&self) -> Option<&PackageRef> {
        self.package.as_ref().or_else(|| self.packages.first())
    }

    pub fn license_text(&self) -> String {
        if let Some(label) = self.license_label.as_deref().filter(|s| !s.trim().is_empty()) {
            return label.to_owned();
        }
        match &self.license {
            Value::String(text) if !text.trim().is_empty() => text.trim().to_owned(),
            Value::Object(map) => {
                let spdx = map.get("spdx").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                let status = map.get("status").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                match (spdx, status) {
                    (Some(spdx), Some(status)) => format!("{spdx} ({status})"),
                    (Some(spdx), None) => spdx.to_owned(),
                    (None, Some(status)) => format!("not provided ({status})"),
                    _ => "Not documented".to_owned(),
                }
            }
            _ => "Not documented".to_owned(),
        }
    }

    pub fn popularity_text(&self) -> String {
        match self.popularity.filter(|v| v.is_finite()) {
            Some(value) => format!("{value:.1}"),
            None => "not documented".to_owned(),
        }
    }

    pub fn date_text(&self) -> String {
        match self.date.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(date) => date.to_owned(),
            None => "unknown".to_owned(),
        }
    }

    pub fn source_text(&self) -> String {
        if !self.source_labels.is_empty() {
            return self.source_labels.join(", ");
        }
        let names: Vec<&str> = self.source_refs.iter().map(|r| r.source.as_str()).filter(|s| !s.is_empty()).collect();
        if names.is_empty() { "unknown".to_owned() } else { names.join(", ") }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SearchFilters {
    pub category: Option<String>,
    pub kind: Option<String>,
    pub compatibility: Option<String>,
    pub source: Option<String>,
    pub license: Option<String>,
    pub ecosystem: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SearchResponse {
    pub schema: String,
    pub catalog_schema: String,
    pub catalog_generated_at: Option<String>,
    pub query: Option<String>,
    pub tokens: Vec<String>,
    pub filters: SearchFilters,
    pub sort: String,
    pub limit: usize,
    pub offset: usize,
    pub total_matches: usize,
    pub returned: usize,
    pub has_more: bool,
    pub next_offset: Option<usize>,
    pub deterministic: bool,
    pub ai_search: bool,
    pub personalized: bool,
    pub install_actions: bool,
    pub read_only: bool,
    pub sort_info: Value,
    pub entries: Vec<Entry>,
}

impl SearchResponse {
    /// Schema/shape validation before the response is shown. Rejects AI/personalized/install
    /// responses, wrong schemas, inconsistent counts, and pages over the bounded limit.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SEARCH_SCHEMA {
            return Err(format!("unexpected marketplace search schema: {}", if self.schema.is_empty() { "(missing)" } else { &self.schema }));
        }
        if self.catalog_schema != CATALOG_SCHEMA {
            return Err("server catalog schema is not athelia.marketplace.catalog.v1".to_owned());
        }
        if !self.read_only || self.ai_search || self.personalized || !self.deterministic {
            return Err("server response is not a static deterministic read-only search result".to_owned());
        }
        if self.install_actions {
            return Err("server response advertises install actions on the browse endpoint".to_owned());
        }
        if self.limit == 0 || self.limit > MAX_PAGE_SIZE || self.returned != self.entries.len() || self.entries.len() > self.limit {
            return Err("server response page bounds are invalid".to_owned());
        }
        if self.entries.iter().any(|entry| entry.id.trim().is_empty() || entry.name.trim().is_empty()) {
            return Err("server response contains an entry without id/name".to_owned());
        }
        Ok(())
    }

    pub fn sort_info_note(&self) -> String {
        let info = &self.sort_info;
        let note = info.get("popularity").and_then(|v| v.get("note")).and_then(Value::as_str).unwrap_or("");
        let date = info.get("date").and_then(|v| v.get("note")).and_then(Value::as_str).unwrap_or("");
        match (note.is_empty(), date.is_empty()) {
            (false, false) => format!("{note} {date}"),
            (false, true) => note.to_owned(),
            (true, false) => date.to_owned(),
            _ => "Missing values sort last; no values are invented.".to_owned(),
        }
    }
}
