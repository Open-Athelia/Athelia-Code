//! Builds the native workspace config binding (`mcp.servers.<key>` / `plugins`) for a verified
//! install descriptor without touching unrelated user configuration.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::descriptor::InstallDescriptor;
use super::install::{ConfigBinding, CONFIG_FILE, InstallError, InstalledItem, ListingRef, check_config_current, display_path, load_config, plugin_count, runtime_executable, runtime_missing};
use super::model::InstallKind;
/// Prepares the enabled-state config target for a new/updated install.
pub(super) fn prepare_config(root: &Path, listing: &ListingRef, descriptor: &InstallDescriptor, slug: &str, store_abs: &Path, existing: Option<&InstalledItem>) -> Result<ConfigBinding, InstallError> {
    if listing.kind == InstallKind::Skill {
        return Ok(ConfigBinding { file: String::new(), section: "skill".to_owned(), key: slug.to_owned(), target: Value::Null, created_outer: false, created_inner: false });
    }
    let entry = descriptor.install.entry().ok_or_else(|| InstallError::new("descriptor_rejected", "Descriptor has no entry file."))?;
    let entry_abs = store_abs.join(entry);
    match listing.kind {
        InstallKind::McpServer => {
            let runtime = descriptor.requires_runtime().ok_or_else(|| InstallError::new("descriptor_rejected", "MCP descriptor has no runtime."))?;
            let node = runtime_executable(runtime).ok_or_else(|| runtime_missing(runtime))?;
            let mut env = Map::new();
            for credential in &descriptor.credentials {
                env.insert(credential.name.clone(), Value::String(format!("{{env:{}}}", credential.name)));
            }
            let mut object = Map::new();
            object.insert("type".to_owned(), Value::String("local".to_owned()));
            object.insert("command".to_owned(), json!([display_path(&node), display_path(&entry_abs)]));
            if !env.is_empty() {
                object.insert("environment".to_owned(), Value::Object(env));
            }
            let key = format!("athelia-marketplace-{slug}");
            let doc = load_config(root)?;
            if let Some(item) = existing {
                check_config_current(&doc, item)?;
            } else {
                match doc.root.get("mcp") {
                    Some(Value::Object(mcp)) => match mcp.get("servers") {
                        Some(Value::Object(servers)) => {
                            if servers.contains_key(&key) {
                                return Err(InstallError::new("config_conflict", format!("opencode.json already contains mcp.servers.{key}; refusing to overwrite user configuration.")));
                            }
                        }
                        Some(_) => return Err(InstallError::new("config_invalid", "The workspace opencode.json `mcp.servers` value is not an object.")),
                        None => {}
                    },
                    Some(_) => return Err(InstallError::new("config_invalid", "The workspace opencode.json `mcp` value is not an object.")),
                    None => {}
                }
            }
            Ok(ConfigBinding { file: CONFIG_FILE.to_owned(), section: "mcp".to_owned(), key, target: Value::Object(object), created_outer: false, created_inner: false })
        }
        InstallKind::OpenCodePlugin => {
            let target = Value::String(display_path(store_abs));
            let key = target.as_str().unwrap_or("").to_owned();
            let doc = load_config(root)?;
            if let Some(item) = existing {
                check_config_current(&doc, item)?;
            } else if plugin_count(&doc, &key)? > 0 {
                return Err(InstallError::new("config_conflict", "opencode.json already lists this plugin path; refusing to duplicate user configuration."));
            }
            Ok(ConfigBinding { file: CONFIG_FILE.to_owned(), section: "plugins".to_owned(), key, target, created_outer: false, created_inner: false })
        }
        InstallKind::Skill => Ok(ConfigBinding { file: String::new(), section: "skill".to_owned(), key: slug.to_owned(), target: Value::Null, created_outer: false, created_inner: false }),
    }
}
