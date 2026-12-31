//! Versioned marketplace install descriptor (`athelia.marketplace.install-descriptor.v1`):
//! strict parsing and validation.
//!
//! Catalog listings are untrusted display metadata. Install descriptors are a separate,
//! website-trusted registry object pinned by the SHA-256 of the exact response bytes at user
//! approval. This module only declares what a descriptor may contain: immutable source archive
//! with hash/size, verified license, OS/arch/runtime compatibility, declared capabilities,
//! credential names (never values), exact dependencies, and a closed install recipe set. Any
//! command/args/env/script key, DSH/Pi entry, unsafe path, or version range is rejected.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::model::InstallKind;

pub const DESCRIPTOR_SCHEMA: &str = "athelia.marketplace.install-descriptor.v1";
pub const MAX_ARTIFACT_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_ARTIFACT_FILES: usize = 512;
pub const MAX_EXTRACTED_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_PATH_DEPTH: usize = 8;

/// Executable/feed fields that must never appear anywhere in an install descriptor.
pub const FORBIDDEN_KEYS: &[&str] = &[
    "command",
    "args",
    "env",
    "script",
    "postinstall",
    "preinstall",
    "install_script",
    "install_spec",
    "hooks",
    "scripts",
    "__proto__",
    "constructor",
    "prototype",
];

pub const ALLOWED_CAPABILITIES: &[&str] = &[
    "workspace:files",
    "mcp:stdio",
    "plugin:server",
    "process:node",
    "network:loopback",
    "network:https",
];

pub const ALLOWED_RUNTIMES: &[&str] = &["node"];
pub const ALLOWED_OS: &[&str] = &["windows", "linux", "macos"];
pub const ALLOWED_ARCH: &[&str] = &["x64", "arm64"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublisherDecl {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDecl {
    pub url: String,
    pub format: String,
    pub sha256: String,
    pub size: u64,
    pub strip_prefix: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicenseDecl {
    pub spdx: String,
    pub status: String,
    pub file: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompatibilityDecl {
    pub os: Vec<String>,
    pub arch: Vec<String>,
    pub hosts: Vec<String>,
    pub min_app_version: String,
    #[serde(default)]
    pub runtimes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsDecl {
    pub status: String,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CredentialDecl {
    pub name: String,
    pub required: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyDecl {
    pub name: String,
    pub version: String,
    pub kind: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum InstallDecl {
    #[serde(rename = "skill")]
    Skill { slug: String },
    #[serde(rename = "mcp_local")]
    McpLocal { transport: String, runtime: String, entry: String },
    #[serde(rename = "opencode_plugin")]
    OpenCodePlugin { runtime: String, entry: String },
}

impl InstallDecl {
    pub fn kind(&self) -> InstallKind {
        match self {
            Self::Skill { .. } => InstallKind::Skill,
            Self::McpLocal { .. } => InstallKind::McpServer,
            Self::OpenCodePlugin { .. } => InstallKind::OpenCodePlugin,
        }
    }

    pub fn runtime(&self) -> Option<&str> {
        match self {
            Self::Skill { .. } => None,
            Self::McpLocal { runtime, .. } | Self::OpenCodePlugin { runtime, .. } => Some(runtime.as_str()),
        }
    }

    pub fn entry(&self) -> Option<&str> {
        match self {
            Self::Skill { .. } => None,
            Self::McpLocal { entry, .. } | Self::OpenCodePlugin { entry, .. } => Some(entry.as_str()),
        }
    }

    pub fn recipe_label(&self) -> String {
        match self {
            Self::Skill { slug } => format!("skill -> .opencode/skills/{slug}"),
            Self::McpLocal { runtime, entry, .. } => format!("MCP stdio via {runtime} ({entry})"),
            Self::OpenCodePlugin { runtime, entry, .. } => format!("OpenCode plugin dir via {runtime} ({entry})"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallDescriptor {
    pub schema: String,
    pub listing_id: String,
    pub kind: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub summary: Option<String>,
    pub publisher: PublisherDecl,
    pub source: SourceDecl,
    pub license: LicenseDecl,
    pub compatibility: CompatibilityDecl,
    pub permissions: PermissionsDecl,
    #[serde(default)]
    pub credentials: Vec<CredentialDecl>,
    #[serde(default)]
    pub dependencies: Vec<DependencyDecl>,
    pub install: InstallDecl,
}

/// Host facts used to validate OS/arch/app-version compatibility.
#[derive(Clone, Debug)]
pub struct HostFacts<'a> {
    pub os: &'a str,
    pub arch: &'a str,
    pub app_version: &'a str,
    pub allow_loopback_http: bool,
}

impl HostFacts<'static> {
    pub fn current(allow_loopback_http: bool) -> Self {
        Self {
            os: current_os(),
            arch: current_arch(),
            app_version: crate::host::config::build_version(),
            allow_loopback_http,
        }
    }
}

pub fn current_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

pub fn current_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "unknown"
    }
}

/// Recursively rejects executable/feed keys and prototype-pollution keys before deserialization.
pub fn reject_forbidden_keys(value: &Value) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if FORBIDDEN_KEYS.iter().any(|forbidden| key.eq_ignore_ascii_case(forbidden)) {
                    return Err(format!("descriptor contains forbidden key `{key}`"));
                }
                reject_forbidden_keys(child)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_forbidden_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Parses raw descriptor response bytes strictly (forbidden keys, unknown fields, schema).
pub fn parse_descriptor(raw: &[u8]) -> Result<InstallDescriptor, String> {
    if raw.len() > 128 * 1024 {
        return Err("install descriptor response exceeds the 128 KiB bound".to_owned());
    }
    let value: Value = serde_json::from_slice(raw).map_err(|_| "install descriptor is not valid JSON".to_owned())?;
    reject_forbidden_keys(&value)?;
    let descriptor: InstallDescriptor = serde_json::from_value(value).map_err(|e| format!("install descriptor shape is invalid: {e}"))?;
    if descriptor.schema != DESCRIPTOR_SCHEMA {
        return Err(format!("unsupported install descriptor schema (expected {DESCRIPTOR_SCHEMA})"));
    }
    Ok(descriptor)
}

impl InstallDescriptor {
    /// Full validation against host facts and (when known) the requested listing id.
    pub fn validate(&self, facts: &HostFacts<'_>, expected_listing: Option<&str>) -> Result<(), String> {
        if self.schema != DESCRIPTOR_SCHEMA {
            return Err("descriptor schema mismatch".to_owned());
        }
        if !valid_listing_id(&self.listing_id) {
            return Err("descriptor listing_id is invalid".to_owned());
        }
        if let Some(expected) = expected_listing {
            if self.listing_id != expected {
                return Err("descriptor listing_id does not match the requested catalog entry".to_owned());
            }
        }
        let declared_kind = InstallKind::parse(&self.kind).ok_or_else(|| format!("descriptor kind `{}` is not supported", self.kind))?;
        if self.install.kind() != declared_kind {
            return Err("descriptor kind does not match its install recipe".to_owned());
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 200 {
            return Err("descriptor name is missing or too long".to_owned());
        }
        if self.summary.as_deref().is_some_and(|s| s.chars().count() > 1000 || s.chars().any(char::is_control)) {
            return Err("descriptor summary is too long or contains control characters".to_owned());
        }
        semver_tuple(&self.version).ok_or_else(|| "descriptor version must be an immutable x.y.z version".to_owned())?;
        if self.publisher.id.trim().is_empty() || self.publisher.name.trim().is_empty() {
            return Err("descriptor publisher is missing".to_owned());
        }
        self.validate_source(facts)?;
        self.validate_license()?;
        self.validate_compatibility(facts)?;
        self.validate_permissions()?;
        self.validate_credentials()?;
        self.validate_dependencies()?;
        self.validate_install()?;
        Ok(())
    }

    fn validate_source(&self, facts: &HostFacts<'_>) -> Result<(), String> {
        let source = &self.source;
        if source.format != "tar.gz" {
            return Err("descriptor source format must be tar.gz".to_owned());
        }
        validate_https_url(&source.url, facts.allow_loopback_http).map_err(|e| format!("descriptor source url rejected: {e}"))?;
        if !is_sha256_hex(&source.sha256) {
            return Err("descriptor source sha256 must be 64 lowercase hex characters".to_owned());
        }
        if source.size == 0 || source.size > MAX_ARTIFACT_BYTES {
            return Err("descriptor source size is outside the allowed range".to_owned());
        }
        if !is_safe_component(&source.strip_prefix) {
            return Err("descriptor source strip_prefix must be one safe path component".to_owned());
        }
        Ok(())
    }

    fn validate_license(&self) -> Result<(), String> {
        let license = &self.license;
        if license.spdx.trim().is_empty()
            || license.spdx.trim() != license.spdx
            || license.spdx.chars().count() > 100
            || license.spdx.chars().any(char::is_control)
        {
            return Err("descriptor license spdx id is missing or invalid".to_owned());
        }
        if license.status != "verified" {
            return Err("descriptor license must be verified before installation".to_owned());
        }
        if !is_safe_rel_path(&license.file) {
            return Err("descriptor license file path is unsafe".to_owned());
        }
        if !is_sha256_hex(&license.sha256) {
            return Err("descriptor license sha256 must be 64 lowercase hex characters".to_owned());
        }
        Ok(())
    }

    fn validate_compatibility(&self, facts: &HostFacts<'_>) -> Result<(), String> {
        let c = &self.compatibility;
        if c.os.is_empty() || c.os.iter().any(|os| !ALLOWED_OS.contains(&os.as_str())) {
            return Err("descriptor compatibility.os contains unsupported values".to_owned());
        }
        if !c.os.iter().any(|os| os == facts.os) {
            return Err(format!("descriptor is not compatible with this operating system ({})", facts.os));
        }
        if c.arch.is_empty() || c.arch.iter().any(|arch| !ALLOWED_ARCH.contains(&arch.as_str())) {
            return Err("descriptor compatibility.arch contains unsupported values".to_owned());
        }
        if !c.arch.iter().any(|arch| arch == facts.arch) {
            return Err(format!("descriptor is not compatible with this architecture ({})", facts.arch));
        }
        if !c.hosts.iter().any(|host| host == "athelia-code") {
            return Err("descriptor does not declare the Athelia Code host".to_owned());
        }
        let min = semver_tuple(&c.min_app_version).ok_or_else(|| "descriptor min_app_version is invalid".to_owned())?;
        let host = semver_prefix(facts.app_version).ok_or_else(|| "host app version is not comparable".to_owned())?;
        if host < min {
            return Err(format!("descriptor requires Athelia Code {}+ (host is {})", c.min_app_version, facts.app_version));
        }
        if c.runtimes.len() > 4 || c.runtimes.iter().any(|r| !ALLOWED_RUNTIMES.contains(&r.as_str())) {
            return Err("descriptor compatibility.runtimes contains an unsupported runtime".to_owned());
        }
        if let Some(runtime) = self.install.runtime() {
            if !c.runtimes.iter().any(|r| r == runtime) {
                return Err(format!("descriptor install runtime `{runtime}` is not declared in compatibility.runtimes"));
            }
        }
        Ok(())
    }

    fn validate_permissions(&self) -> Result<(), String> {
        let p = &self.permissions;
        if p.status != "declared" {
            return Err("descriptor permissions.status must be `declared`".to_owned());
        }
        if p.capabilities.len() > 16 {
            return Err("descriptor declares too many capabilities".to_owned());
        }
        for capability in &p.capabilities {
            if !ALLOWED_CAPABILITIES.contains(&capability.as_str()) {
                return Err(format!("descriptor capability `{capability}` is not recognized"));
            }
        }
        if p.notes.as_deref().is_some_and(|n| n.chars().count() > 1000) {
            return Err("descriptor permissions notes are too long".to_owned());
        }
        Ok(())
    }

    fn validate_credentials(&self) -> Result<(), String> {
        if self.credentials.len() > 64 {
            return Err("descriptor declares too many credentials".to_owned());
        }
        let mut seen: Vec<&str> = Vec::new();
        for credential in &self.credentials {
            if !valid_env_name(&credential.name) {
                return Err(format!("descriptor credential name `{}` is not an environment variable name", credential.name));
            }
            if seen.iter().any(|name| name.eq_ignore_ascii_case(&credential.name)) {
                return Err(format!("descriptor declares credential `{}` more than once", credential.name));
            }
            seen.push(&credential.name);
            if credential.description.chars().count() > 500 {
                return Err("descriptor credential description is too long".to_owned());
            }
        }
        Ok(())
    }

    fn validate_dependencies(&self) -> Result<(), String> {
        if self.dependencies.len() > 128 {
            return Err("descriptor declares too many dependencies".to_owned());
        }
        for dependency in &self.dependencies {
            if dependency.name.trim().is_empty() || dependency.name.chars().count() > 120 {
                return Err("descriptor dependency name is invalid".to_owned());
            }
            if !is_exact_version(&dependency.version) {
                return Err(format!("descriptor dependency `{}` must pin an exact version", dependency.name));
            }
            match dependency.kind.as_str() {
                "bundled" => {
                    let path = dependency.path.as_deref().ok_or_else(|| format!("bundled dependency `{}` needs a path", dependency.name))?;
                    if !is_safe_rel_path(path) {
                        return Err(format!("bundled dependency `{}` path is unsafe", dependency.name));
                    }
                    let sha = dependency.sha256.as_deref().ok_or_else(|| format!("bundled dependency `{}` needs a sha256", dependency.name))?;
                    if !is_sha256_hex(sha) {
                        return Err(format!("bundled dependency `{}` sha256 is invalid", dependency.name));
                    }
                }
                "runtime" => {
                    if dependency.path.is_some() || dependency.sha256.is_some() {
                        return Err(format!("runtime dependency `{}` must not carry a bundled path or hash", dependency.name));
                    }
                    if !ALLOWED_RUNTIMES.contains(&dependency.name.as_str()) {
                        return Err(format!("runtime dependency `{}` is not a supported runtime", dependency.name));
                    }
                }
                other => return Err(format!("descriptor dependency `{}` has unsupported kind `{other}`", dependency.name)),
            }
        }
        Ok(())
    }

    fn validate_install(&self) -> Result<(), String> {
        match &self.install {
            InstallDecl::Skill { slug } => {
                if slug.is_empty()
                    || slug.len() > 40
                    || slug.len() < 2
                    || slug.starts_with('-')
                    || slug.ends_with('-')
                    || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                {
                    return Err("skill slug must match ^[a-z0-9][a-z0-9-]{1,39}$ without a trailing dash".to_owned());
                }
            }
            InstallDecl::McpLocal { transport, runtime, entry } => {
                if transport != "stdio" {
                    return Err("local MCP descriptor transport must be stdio".to_owned());
                }
                if runtime != "node" {
                    return Err("local MCP descriptor runtime must be node".to_owned());
                }
                if !is_safe_rel_path(entry) {
                    return Err("local MCP descriptor entry path is unsafe".to_owned());
                }
            }
            InstallDecl::OpenCodePlugin { runtime, entry } => {
                if runtime != "node" {
                    return Err("OpenCode plugin descriptor runtime must be node".to_owned());
                }
                if !is_safe_rel_path(entry) {
                    return Err("OpenCode plugin descriptor entry path is unsafe".to_owned());
                }
            }
        }
        Ok(())
    }

    /// Concrete filesystem health this descriptor relies on (license path safety already checked).
    pub fn requires_runtime(&self) -> Option<&str> {
        self.install.runtime()
    }
}

pub fn valid_listing_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 200 && !id.chars().any(|c| c.is_control())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn valid_env_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (3..=64).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

/// A single safe path component: no separators, no drive/stream colon, no control characters, not
/// `.`/`..`, no Windows reserved device names, no trailing dot/space, bounded length.
pub fn is_safe_component(component: &str) -> bool {
    if component.is_empty() || component.len() > 80 || component == "." || component == ".." {
        return false;
    }
    if component.ends_with('.') || component.ends_with(' ') || component.starts_with(' ') {
        return false;
    }
    if component.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
        return false;
    }
    let stem = component.split('.').next().unwrap_or(component).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    !reserved
}

/// Relative archive/config path made only of safe components (`/` separated, 1..=8 components).
pub fn is_safe_rel_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 200 || path.starts_with('/') || path.ends_with('/') {
        return false;
    }
    let count = path.split('/').count();
    count >= 1 && count <= MAX_PATH_DEPTH && path.split('/').all(is_safe_component)
}

/// Parses a strict immutable `x.y.z` version (numeric only, no ranges).
pub fn semver_tuple(value: &str) -> Option<(u64, u64, u64)> {
    let mut parts = value.trim().split('.');
    let major = parse_numeric(parts.next()?)?;
    let minor = parse_numeric(parts.next()?)?;
    let patch = parse_numeric(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Parses the numeric `x.y.z` prefix of a host build version such as `0.0.1-ci`.
pub fn semver_prefix(value: &str) -> Option<(u64, u64, u64)> {
    let trimmed = value.trim().trim_start_matches('v');
    let mut parts = trimmed.split(['.', '-', '+']);
    let major = parse_numeric(parts.next()?)?;
    let minor = parse_numeric(parts.next()?)?;
    let patch = parse_numeric(parts.next()?)?;
    Some((major, minor, patch))
}

fn parse_numeric(part: &str) -> Option<u64> {
    if part.is_empty() || part.len() > 9 || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// Rejects version ranges, tags and wildcards.
pub fn is_exact_version(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.len() <= 64
        && !["latest", "next", "beta", "x", "*"]
            .iter()
            .any(|bad| value.eq_ignore_ascii_case(bad))
        && !value.chars().any(|c| matches!(c, '^' | '~' | '>' | '<' | '*' | '|' | ' ' | '=' | '@'))
        && value.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Validates an https URL (or loopback http only when `allow_loopback_http` is explicitly set for
/// isolated fixtures). No userinfo, no fragment, bounded length.
pub fn validate_https_url(raw: &str, allow_loopback_http: bool) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 512 || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("url is empty, too long, or contains control characters".to_owned());
    }
    let parsed = Url::parse(raw).map_err(|_| "url is not a valid absolute URL".to_owned())?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return Err("url must not carry credentials or a fragment".to_owned());
    }
    let host = parsed.host_str().ok_or_else(|| "url has no host".to_owned())?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if allow_loopback_http && is_loopback_host(host) => Ok(()),
        "http" => Err("only https URLs are allowed".to_owned()),
        _ => Err("unsupported URL scheme".to_owned()),
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
