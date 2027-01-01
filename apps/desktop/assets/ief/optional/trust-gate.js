// Shared native-trust helpers for the app-owned optional IEF plugins.
//
// Trust comes only from the host-published app-owned snapshot derived from the
// desktop's explicit workspace trust list; env flags, client claims and workspace
// config are never accepted as trust. Account identity comes only from the
// host-derived scope env paired with its host-published snapshot. This module
// performs no workspace file reads.

import { existsSync, lstatSync, readFileSync, realpathSync, statSync, watch } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const TRUST_SNAPSHOT_SCHEMA = "athelia.ief.optional.trust.v1";
export const MEMORY_SCOPE_SCHEMA = "athelia.ief.optional.memory-scope.v1";
export const REVERSIBLE_CONSENT_SCHEMA = "athelia.ief.optional.reversible-consent.v1";
export const ACCOUNT_SCOPE_ENV = "ATHELIA_IEF_MEMORY_ACCOUNT_SCOPE";
export const MEMORY_TRUSTED_ENV = "ATHELIA_IEF_MEMORY_TRUSTED";
export const REVERSIBLE_READY_ENV = "ATHELIA_IEF_REVERSIBLE_CONTEXT_READY";
export const REVERSIBLE_OPT_IN_ENV = "ATHELIA_IEF_REVERSIBLE_CONTEXT";
export const GATE_PHASE = Object.freeze({
  WAITING: "waiting",
  ACTIVE: "active",
  BLOCKED: "blocked",
  DISPOSED: "disposed",
});
const MAX_TRUSTED_ROOTS = 512;
const MAX_TRUST_PATH = 4096;
const MAX_SNAPSHOT_BYTES = 1024 * 1024;
const MAX_SCOPE_SNAPSHOT_BYTES = 64 * 1024;
const MAX_CONTEXT_TEXT = 4096;
const ACCOUNT_SCOPE_RE = /^[A-Za-z0-9._:-]{8,128}$/;

function stripWinPrefix(value) {
  const text = String(value ?? "");
  if (text.startsWith("\\\\?\\UNC\\")) return `\\\\${text.slice(8)}`;
  if (text.startsWith("\\\\?\\")) return text.slice(4);
  return text;
}

function normalizePathKey(value) {
  let key = stripWinPrefix(value).replace(/\\/g, "/");
  while (key.length > 1 && key.endsWith("/") && !/^[A-Za-z]:\/$/.test(key)) {
    key = key.slice(0, -1);
  }
  const windows = process.platform === "win32" || /^[A-Za-z]:\//.test(key) || key.startsWith("//");
  return windows ? key.toLowerCase() : key;
}

function lifecyclePaths() {
  try {
    const moduleDir = path.dirname(path.resolve(fileURLToPath(import.meta.url)));
    const base = path.basename(moduleDir);
    let iefDir;
    if (base === "optional" || base === "memory") {
      iefDir = path.dirname(moduleDir);
    } else {
      const kindDir = path.dirname(moduleDir);
      const kind = path.basename(kindDir);
      if (kind !== "optional" && kind !== "memory") return null;
      iefDir = path.dirname(kindDir);
    }
    if (path.basename(iefDir) !== "ief") return null;
    return {
      trust: path.join(iefDir, "trust", "current.json"),
      scope: path.join(iefDir, "memory-scope", "current.json"),
      consent: path.join(iefDir, "reversible", "current.json"),
    };
  } catch {
    return null;
  }
}

const LIFECYCLE_PATHS = lifecyclePaths();
const TRUST_FILE = LIFECYCLE_PATHS ? LIFECYCLE_PATHS.trust : null;
const SCOPE_FILE = LIFECYCLE_PATHS ? LIFECYCLE_PATHS.scope : null;
const CONSENT_FILE = LIFECYCLE_PATHS ? LIFECYCLE_PATHS.consent : null;

function validTrustPath(value) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= MAX_TRUST_PATH &&
    !/[\u0000-\u001f]/.test(value)
  );
}

function canonicalWorkspacePath(raw) {
  if (typeof raw !== "string" || !path.isAbsolute(raw) || !validTrustPath(raw)) return null;
  try {
    const resolved = realpathSync.native ? realpathSync.native(raw) : realpathSync(raw);
    if (!statSync(resolved).isDirectory()) return null;
    return normalizePathKey(stripWinPrefix(resolved));
  } catch {
    return null;
  }
}

function realDirectory(path) {
  try {
    const meta = lstatSync(path);
    return meta.isDirectory() && !meta.isSymbolicLink();
  } catch {
    return false;
  }
}

function readRegularJson(file, maxBytes) {
  if (!file) return null;
  try {
    const dir = path.dirname(file);
    if (!realDirectory(path.dirname(dir)) || !realDirectory(dir)) return null;
    const meta = lstatSync(file);
    if (!meta.isFile() || meta.isSymbolicLink() || meta.size <= 0 || meta.size > maxBytes) {
      return null;
    }
    const value = JSON.parse(readFileSync(file, "utf8"));
    return value && typeof value === "object" && !Array.isArray(value) ? value : null;
  } catch {
    return null;
  }
}

function readTrustedRoots() {
  const value = readRegularJson(TRUST_FILE, MAX_SNAPSHOT_BYTES);
  if (!value) return null;
  const keys = Object.keys(value);
  if (keys.length !== 2 || !keys.includes("schema") || !keys.includes("trusted")) return null;
  if (value.schema !== TRUST_SNAPSHOT_SCHEMA || !Array.isArray(value.trusted)) return null;
  if (value.trusted.length > MAX_TRUSTED_ROOTS) return null;
  const roots = [];
  for (const entry of value.trusted) {
    if (!validTrustPath(entry)) return null;
    roots.push(normalizePathKey(entry));
  }
  return roots;
}

export function workspaceIsTrusted(workspaceDirectory) {
  const current = canonicalWorkspacePath(workspaceDirectory);
  if (!current) return false;
  const roots = readTrustedRoots();
  return Boolean(roots && roots.includes(current));
}

export function captureWorkspaceDirectory(ctx) {
  const location = ctx && typeof ctx === "object" ? ctx.location : undefined;
  return location && typeof location === "object" && typeof location.directory === "string"
    ? location.directory
    : null;
}

function safeContextText(value, max = MAX_CONTEXT_TEXT) {
  return typeof value === "string" && value.length > 0 && value.length <= max && !value.includes("\u0000")
    ? value
    : undefined;
}

/** Frozen whitelist view for sibling factories; never forwards authority fields or symbols. */
export function createFactoryContext(ctx) {
  const view = {};
  const location = ctx && typeof ctx === "object" ? ctx.location : undefined;
  if (location && typeof location === "object" && !Array.isArray(location)) {
    const safeLocation = {};
    const directory = safeContextText(location.directory);
    if (directory !== undefined) safeLocation.directory = directory;
    const workspaceID = safeContextText(location.workspaceID, 1024);
    if (workspaceID !== undefined) safeLocation.workspaceID = workspaceID;
    const project = location.project;
    if (project && typeof project === "object" && !Array.isArray(project)) {
      const safeProject = {};
      const id = safeContextText(project.id, 1024);
      if (id !== undefined) safeProject.id = id;
      const projectDirectory = safeContextText(project.directory);
      if (projectDirectory !== undefined) safeProject.directory = projectDirectory;
      const canonical = safeContextText(project.canonical);
      if (canonical !== undefined) safeProject.canonical = canonical;
      if (Object.keys(safeProject).length > 0) safeLocation.project = Object.freeze(safeProject);
    }
    if (Object.keys(safeLocation).length > 0) view.location = Object.freeze(safeLocation);
  }
  return Object.freeze(view);
}

export function validMemoryAccountScope(scope) {
  return typeof scope === "string" && ACCOUNT_SCOPE_RE.test(scope);
}

export function readMemoryAccountScope() {
  const env = globalThis.process && globalThis.process.env;
  const scope = env ? env[ACCOUNT_SCOPE_ENV] : undefined;
  return validMemoryAccountScope(scope) ? scope : null;
}

export function memoryLoaderMarked() {
  const env = globalThis.process && globalThis.process.env;
  return Boolean(env && env[MEMORY_TRUSTED_ENV] === "1");
}

function readReversibleConsent() {
  const value = readRegularJson(CONSENT_FILE, 4096);
  if (!value) return null;
  const keys = Object.keys(value);
  if (keys.length !== 3 || !keys.includes("schema") || !keys.includes("enabled") || !keys.includes("generation")) {
    return null;
  }
  if (value.schema !== REVERSIBLE_CONSENT_SCHEMA) return null;
  if (typeof value.enabled !== "boolean") return null;
  if (typeof value.generation !== "string" || !/^[0-9a-fA-F]{1,64}$/.test(value.generation)) return null;
  return value;
}

/** Host-published consent must remain true on every hook; false/missing/malformed revokes. */
export function reversibleConsentEnabled() {
  const consent = readReversibleConsent();
  return Boolean(consent && consent.enabled === true);
}

export function reversibleLoaderMarked() {
  const env = globalThis.process && globalThis.process.env;
  return Boolean(
    env &&
      env[REVERSIBLE_READY_ENV] === "1" &&
      env[REVERSIBLE_OPT_IN_ENV] === "1" &&
      reversibleConsentEnabled(),
  );
}

function readPublishedMemoryScope() {
  const value = readRegularJson(SCOPE_FILE, MAX_SCOPE_SNAPSHOT_BYTES);
  if (!value) return null;
  const keys = Object.keys(value);
  if (
    keys.length !== 3 ||
    !keys.includes("schema") ||
    !keys.includes("scope") ||
    !keys.includes("generation")
  ) {
    return null;
  }
  if (value.schema !== MEMORY_SCOPE_SCHEMA) return null;
  if (typeof value.generation !== "string" || !/^[0-9a-f]{1,64}$/.test(value.generation)) return null;
  if (value.scope === null) return { scope: null, generation: value.generation };
  if (!validMemoryAccountScope(value.scope)) return null;
  return { scope: value.scope, generation: value.generation };
}

/**
 * Requires the host-derived env scope to match the host-published scope snapshot; returns the
 * captured snapshot (including its unique generation marker) or null.
 */
export function memoryScopeBinding(scope) {
  if (!validMemoryAccountScope(scope) || readMemoryAccountScope() !== scope) return null;
  const snapshot = readPublishedMemoryScope();
  if (!snapshot || snapshot.scope !== scope) return null;
  return snapshot;
}

/** Requires the host-derived env scope to match the host-published scope snapshot. */
export function memoryScopeIsCurrent(scope) {
  return memoryScopeBinding(scope) !== null;
}

function watchSnapshotDirs(files, onChange) {
  const dirs = [...new Set(files.filter(Boolean).map((file) => path.dirname(file)).filter(existsSync))];
  if (dirs.length === 0) return null;
  const watchers = [];
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    for (const watcher of watchers) {
      try {
        watcher.close();
      } catch {}
    }
  };
  const fail = () => {
    close();
    onChange(true);
  };
  try {
    for (const dir of dirs) {
      const watcher = watch(dir, { persistent: false }, () => {
        if (!closed) onChange(false);
      });
      watcher.on("error", fail);
      watchers.push(watcher);
    }
  } catch {
    close();
    return null;
  }
  return close;
}

/** Watch the app-owned trust snapshot directory; returns a bounded close function or null. */
export function watchTrustChanges(onChange) {
  return watchSnapshotDirs([TRUST_FILE], onChange);
}

/** Watch both trust and account-scope snapshot directories for the memory plugin. */
export function watchMemoryChanges(onChange) {
  return watchSnapshotDirs([TRUST_FILE, SCOPE_FILE], onChange);
}
