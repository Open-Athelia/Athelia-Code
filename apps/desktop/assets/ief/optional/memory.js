// Athelia optional reviewed project decision memory (process-local unless the host
// supplies a trusted account scope). Self-contained ESM asset; no workspace reads,
// no raw transcripts, no model/provider calls, no permission changes, no network.
//
// Two entry surfaces:
//   1. `createMemoryHooks(ctx)` — synchronous hook factory for the optional entry
//      composer. It returns an empty frozen hook map: memory never injects context,
//      mutates prompts or runs automatically. Stock entry passes only a sanitized
//      location view (no command/form/storage authority), so it stays inert.
//   2. `export default { id: "athelia.ief.memory", setup(ctx) }` — distinct opt-in
//      memory-only host workflow for a loader that deploys this file as a separate
//      app-owned plugin. It registers the native `/memory` command and uses the
//      supported OpenCode structured form as the explicit user approval surface.
//
// A command invocation alone only creates a review proposal. Nothing is committed
// unless the user answers the host approval form with approve: true. Model text and
// tool output are never read or accepted as approval. Pending proposals are never
// written to storage. Durable storage is used only when the host supplies a trusted
// account-scope token (`ATHELIA_IEF_MEMORY_ACCOUNT_SCOPE`); otherwise memory is
// bounded process memory only and reports its true mode.

import { createHash, randomBytes } from "node:crypto";

export const OPTIONAL_MEMORY_SCHEMA = "athelia.ief.optional.memory.v1";
const STATE_SCHEMA = "athelia.ief.optional.memory.state.v1";
const REVIEW_SCHEMA = "athelia.ief.optional.memory.review.v1";
const ACCOUNT_SCOPE_ENV = "ATHELIA_IEF_MEMORY_ACCOUNT_SCOPE";
const LOADER_TRUST_ENV = "ATHELIA_IEF_MEMORY_TRUSTED";
const HEX64 = /^[0-9a-f]{64}$/;
const ID_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,95}$/;
const SCOPE_TOKEN_RE = /^[A-Za-z0-9._:-]{8,128}$/;
const UNSAFE_PATH_RE = /[\u0000-\u001f:*?"<>|]/;

export const OPTIONAL_MEMORY_LIMITS = Object.freeze({
  maxCurrent: 12,
  maxSuperseded: 64,
  maxRevoked: 32,
  maxStatementChars: 600,
  maxScopePaths: 6,
  maxPathChars: 96,
  maxReasonChars: 200,
  maxStateBytes: 65536,
  maxReviewDescriptionChars: 1900,
  maxReadMessageChars: 3500,
  maxCommandTextChars: 4096,
  maxMemoryOnlyScopes: 32,
  formTimeoutMs: 300000,
  formPollMs: 500,
});

export const OPTIONAL_MEMORY_MODE = Object.freeze({
  MEMORY_ONLY: "memory_only",
  DURABLE: "durable",
});

const REVIEW = Object.freeze({
  AWAITING_FORM: "awaiting_form",
  AWAITING_USER: "awaiting_user",
  APPROVED: "approved",
  DENIED: "denied",
  EXPIRED: "expired",
  CANCELLED: "cancelled",
  STALE: "stale",
  COMMITTED: "committed",
  FAILED: "failed",
});

const ZERO_DIGEST = "0".repeat(64);
const MAX_RECORD_VERSION = 1_000_000_000;
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function isPlainObject(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}
function hasExactKeys(value, keys) {
  if (!isPlainObject(value)) return false;
  const actual = Object.keys(value);
  return actual.length === keys.length && keys.every((key) => Object.hasOwn(value, key));
}
function validString(value, max) {
  return typeof value === "string" && value.length > 0 && value.length <= max && !value.includes("\u0000");
}
function validInt(value, min = 1) {
  return Number.isSafeInteger(value) && value >= min && value <= MAX_RECORD_VERSION;
}
function sha256Hex(text) {
  return createHash("sha256").update(text, "utf8").digest("hex");
}
function canonicalJson(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map((item) => canonicalJson(item)).join(",")}]`;
  return `{${Object.keys(value)
    .sort()
    .map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key])}`)
    .join(",")}}`;
}
function cloneJson(value) {
  return JSON.parse(JSON.stringify(value));
}
function utf8Bytes(text) {
  return new TextEncoder().encode(text).length;
}
function boundMessage(text, max = OPTIONAL_MEMORY_LIMITS.maxReadMessageChars) {
  if (text.length <= max) return text;
  const suffix = "\n... (truncated; use /memory show <id>)";
  return `${text.slice(0, Math.max(0, max - suffix.length))}${suffix}`;
}
function normalizePath(raw) {
  if (typeof raw !== "string") return null;
  let value = raw.trim().replaceAll("\\", "/");
  if (!value || value.length > OPTIONAL_MEMORY_LIMITS.maxPathChars || UNSAFE_PATH_RE.test(value)) return null;
  while (value.endsWith("/")) value = value.slice(0, -1);
  if (!value || value.startsWith("/")) return null;
  const parts = value.split("/");
  if (parts.some((part) => part === "" || part === "." || part === "..")) return null;
  return parts.join("/");
}
function normalizeScopePaths(paths) {
  if (!Array.isArray(paths) || paths.length === 0 || paths.length > OPTIONAL_MEMORY_LIMITS.maxScopePaths) return null;
  const out = [];
  for (const raw of paths) {
    const path = normalizePath(raw);
    if (!path || out.includes(path)) return null;
    out.push(path);
  }
  out.sort();
  return out;
}
function normalizeStatement(raw) {
  if (typeof raw !== "string") return null;
  const text = raw.replace(/\r\n?/g, "\n").trim();
  if (!text || text.length > OPTIONAL_MEMORY_LIMITS.maxStatementChars || text.includes("\u0000")) return null;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x20 && code !== 0x09 && code !== 0x0a) return null;
  }
  return text;
}
function normalizeReason(raw) {
  if (typeof raw !== "string") return null;
  const text = raw.replace(/[\u0000-\u001f]+/g, " ").trim();
  return text.length > 0 && text.length <= OPTIONAL_MEMORY_LIMITS.maxReasonChars ? text : null;
}
function normalizePathKey(raw) {
  if (typeof raw !== "string") return null;
  let value = raw.trim().replaceAll("\\", "/");
  if (!value || value.includes("\u0000")) return null;
  while (value.length > 1 && value.endsWith("/")) value = value.slice(0, -1);
  return value;
}
function stateCore(state) {
  return {
    schema: state.schema,
    scope: state.scope,
    revision: state.revision,
    current: state.current,
    superseded: state.superseded,
    revoked: state.revoked,
  };
}
function withDigest(core) {
  return { ...core, digest: sha256Hex(canonicalJson(core)) };
}
function emptyState(scope) {
  return withDigest({
    schema: STATE_SCHEMA,
    scope: { account: scope.account, session: scope.session, workspace: scope.workspace },
    revision: 0,
    current: [],
    superseded: [],
    revoked: [],
  });
}
function validRecord(record, kind) {
  const common = ["id", "version", "statement", "scope", "status", "revision", "approvalDigest"];
  const keys =
    kind === "current"
      ? common
      : kind === "superseded"
        ? [...common, "supersededAtRevision", "supersededByVersion"]
        : [...common, "revokedAtRevision", "revokeReason"];
  if (!hasExactKeys(record, keys)) return false;
  if (typeof record.id !== "string" || !ID_RE.test(record.id)) return false;
  if (!validInt(record.version) || !validInt(record.revision)) return false;
  if (typeof record.statement !== "string") return false;
  const statement = normalizeStatement(record.statement);
  if (statement === null || statement !== record.statement) return false;
  const paths = normalizeScopePaths(record.scope);
  if (paths === null || canonicalJson(paths) !== canonicalJson(record.scope)) return false;
  if (record.status !== kind) return false;
  if (typeof record.approvalDigest !== "string" || !HEX64.test(record.approvalDigest)) return false;
  if (kind === "superseded" && (!validInt(record.supersededAtRevision) || !validInt(record.supersededByVersion) ||
      record.supersededByVersion <= record.version || record.supersededAtRevision <= record.revision)) return false;
  if (kind === "revoked" && (!validInt(record.revokedAtRevision) || record.revokedAtRevision <= record.revision ||
      typeof record.revokeReason !== "string" || normalizeReason(record.revokeReason) !== record.revokeReason)) return false;
  return true;
}
function validateState(raw, expectedScope) {
  if (!hasExactKeys(raw, ["schema", "scope", "revision", "current", "superseded", "revoked", "digest"])) {
    return null;
  }
  if (raw.schema !== STATE_SCHEMA || !validInt(raw.revision, 0)) return null;
  if (!hasExactKeys(raw.scope, ["account", "session", "workspace"])) return null;
  if (canonicalJson(raw.scope) !== canonicalJson(expectedScope)) return null;
  if (!Array.isArray(raw.current) || raw.current.length > OPTIONAL_MEMORY_LIMITS.maxCurrent) return null;
  if (!Array.isArray(raw.superseded) || raw.superseded.length > OPTIONAL_MEMORY_LIMITS.maxSuperseded) return null;
  if (!Array.isArray(raw.revoked) || raw.revoked.length > OPTIONAL_MEMORY_LIMITS.maxRevoked) return null;
  const ids = new Set();
  for (const record of raw.current) {
    if (!validRecord(record, "current") || ids.has(record.id) || record.revision > raw.revision) return null;
    ids.add(record.id);
  }
  for (const record of raw.superseded) {
    if (!validRecord(record, "superseded") || record.revision > raw.revision || record.supersededAtRevision > raw.revision) return null;
  }
  for (const record of raw.revoked) {
    if (!validRecord(record, "revoked") || record.revision > raw.revision || record.revokedAtRevision > raw.revision) return null;
  }
  if (typeof raw.digest !== "string" || !HEX64.test(raw.digest)) return null;
  if (sha256Hex(canonicalJson(stateCore(raw))) !== raw.digest) return null;
  return cloneJson(raw);
}
function versionsForId(state, id) {
  let max = 0;
  for (const list of [state.current, state.superseded, state.revoked]) {
    for (const record of list) if (record.id === id && record.version > max) max = record.version;
  }
  return max;
}
function archiveSuperseded(old, atRevision, byVersion) {
  return {
    id: old.id,
    version: old.version,
    statement: old.statement,
    scope: old.scope,
    status: "superseded",
    revision: old.revision,
    approvalDigest: old.approvalDigest,
    supersededAtRevision: atRevision,
    supersededByVersion: byVersion,
  };
}
function summaryFor(action, old, oldArchived, nextVersion, reason) {
  const lines = [];
  if (action.kind === "add") {
    lines.push(old ? `Supersede decision "${action.id}" as v${nextVersion}` : `Add decision "${action.id}" as v${nextVersion}`);
    lines.push(`Scope: ${action.paths.join(", ")}`);
    lines.push(`Statement: ${action.statement}`);
    if (old) lines.push(`Current v${old.version} to archive: ${old.statement}`);
  } else if (action.kind === "revoke") {
    lines.push(`Revoke decision "${action.id}" v${old.version}`);
    lines.push(`Scope: ${old.scope.join(", ")}`);
    lines.push(`Statement: ${old.statement}`);
    lines.push(`Reason: ${action.reason}`);
  } else {
    lines.push(`Restore decision "${action.id}" as v${nextVersion}`);
    lines.push(`Archived v${oldArchived.version} (revision ${oldArchived.revision}, ${oldArchived.status}): ${oldArchived.statement}`);
    lines.push(`Scope: ${oldArchived.scope.join(", ")}`);
    if (old) lines.push(`Current v${old.version} to archive: ${old.statement}`);
  }
  if (reason) lines.push(`Review reason: ${reason}`);
  return lines.join("\n");
}
function planAction(state, action, approvalDigest) {
  const next = cloneJson(state);
  next.revision = state.revision + 1;
  next.digest = "";
  let summary = "";
  if (action.kind === "add") {
    const index = next.current.findIndex((entry) => entry.id === action.id);
    const old = index >= 0 ? next.current[index] : null;
    if (old && old.statement === action.statement && canonicalJson(old.scope) === canonicalJson(action.paths)) {
      return { ok: false, reason: "no_change" };
    }
    const nextVersion = versionsForId(state, action.id) + 1;
    if (old) {
      if (next.superseded.length >= OPTIONAL_MEMORY_LIMITS.maxSuperseded) return { ok: false, reason: "history_limit" };
      next.superseded.push(archiveSuperseded(old, next.revision, nextVersion));
    } else if (next.current.length >= OPTIONAL_MEMORY_LIMITS.maxCurrent) {
      return { ok: false, reason: "current_limit" };
    }
    const record = {
      id: action.id, version: nextVersion, statement: action.statement, scope: action.paths,
      status: "current", revision: next.revision, approvalDigest,
    };
    if (old) next.current[index] = record;
    else next.current.push(record);
    next.current.sort((a, b) => a.id.localeCompare(b.id));
    summary = summaryFor(action, old, null, nextVersion, null);
  } else if (action.kind === "revoke") {
    const index = next.current.findIndex((entry) => entry.id === action.id);
    if (index < 0) return { ok: false, reason: "not_found" };
    if (next.revoked.length >= OPTIONAL_MEMORY_LIMITS.maxRevoked) return { ok: false, reason: "history_limit" };
    const old = next.current.splice(index, 1)[0];
    next.revoked.push({
      id: old.id,
      version: old.version,
      statement: old.statement,
      scope: old.scope,
      status: "revoked",
      revision: old.revision,
      approvalDigest: old.approvalDigest,
      revokedAtRevision: next.revision,
      revokeReason: action.reason,
    });
    summary = summaryFor(action, old, null, old.version, null);
  } else if (action.kind === "restore") {
    const history = [...state.superseded, ...state.revoked].filter((entry) => entry.id === action.id);
    if (history.length === 0) return { ok: false, reason: "no_history" };
    history.sort((a, b) => b.version - a.version || b.revision - a.revision);
    const archived = history[0];
    const index = next.current.findIndex((entry) => entry.id === action.id);
    const old = index >= 0 ? next.current[index] : null;
    if (old && old.statement === archived.statement && canonicalJson(old.scope) === canonicalJson(archived.scope)) {
      return { ok: false, reason: "no_change" };
    }
    const nextVersion = versionsForId(state, action.id) + 1;
    if (old) {
      if (next.superseded.length >= OPTIONAL_MEMORY_LIMITS.maxSuperseded) return { ok: false, reason: "history_limit" };
      next.superseded.push(archiveSuperseded(old, next.revision, nextVersion));
    } else if (next.current.length >= OPTIONAL_MEMORY_LIMITS.maxCurrent) {
      return { ok: false, reason: "current_limit" };
    }
    const record = {
      id: action.id, version: nextVersion, statement: archived.statement, scope: archived.scope,
      status: "current", revision: next.revision, approvalDigest,
    };
    if (old) next.current[index] = record;
    else next.current.push(record);
    next.current.sort((a, b) => a.id.localeCompare(b.id));
    summary = summaryFor(action, old, archived, nextVersion, null);
  } else {
    return { ok: false, reason: "invalid_action" };
  }
  next.schema = STATE_SCHEMA;
  next.scope = { ...state.scope };
  const core = stateCore(next);
  next.digest = sha256Hex(canonicalJson(core));
  if (utf8Bytes(canonicalJson(next)) > OPTIONAL_MEMORY_LIMITS.maxStateBytes) {
    return { ok: false, reason: "state_budget_exceeded" };
  }
  if (summary.length > OPTIONAL_MEMORY_LIMITS.maxReviewDescriptionChars) {
    return { ok: false, reason: "review_summary_too_long" };
  }
  if (!validateState(next, state.scope)) return { ok: false, reason: "state_invalid" };
  return { ok: true, state: next, summary };
}
const PLAN_FAILURES = Object.freeze({
  no_change: "That would make no change; nothing was proposed.",
  not_found: "No current decision has that id.",
  no_history: "No archived version exists to restore for that id.",
  current_limit: "The bounded memory limit is reached; nothing was proposed.",
  history_limit: "The bounded memory limit is reached; nothing was proposed.",
  state_budget_exceeded: "The bounded memory size limit is reached; nothing was proposed.",
  review_summary_too_long: "The review summary is too long; shorten the decision or scope; nothing was proposed.",
});

function planFailureMessage(reason) {
  return PLAN_FAILURES[reason] || "The proposed memory change is invalid; nothing was proposed.";
}
function parseCommand(rawText) {
  if (typeof rawText !== "string" || rawText.length > OPTIONAL_MEMORY_LIMITS.maxCommandTextChars) {
    return { kind: "error", message: "Memory command input is invalid." };
  }
  const text = rawText.trim();
  if (!text || text.toLowerCase() === "help") return { kind: "help" };
  const match = /^(\S+)(?:\s+([\s\S]*))?$/.exec(text);
  if (!match) return { kind: "help" };
  const op = match[1].toLowerCase();
  const rest = (match[2] ?? "").trim();
  if (op === "list") return rest ? { kind: "error", message: "Usage: /memory list" } : { kind: "list" };
  if (op === "show") {
    if (!ID_RE.test(rest)) return { kind: "error", message: "Usage: /memory show <id>" };
    return { kind: "show", id: rest };
  }
  if (op === "history") {
    if (rest && !ID_RE.test(rest)) return { kind: "error", message: "Usage: /memory history [id]" };
    return { kind: "history", id: rest || null };
  }
  if (op === "restore") {
    if (!ID_RE.test(rest)) return { kind: "error", message: "Usage: /memory restore <id>" };
    return { kind: "action", action: { kind: "restore", id: rest } };
  }
  if (op === "revoke") {
    const parts = rest.split("|");
    if (parts.length !== 2) return { kind: "error", message: "Usage: /memory revoke <id> | <reason>" };
    const id = parts[0].trim();
    const reason = normalizeReason(parts[1]);
    if (!ID_RE.test(id) || !reason) return { kind: "error", message: "Usage: /memory revoke <id> | <reason>" };
    return { kind: "action", action: { kind: "revoke", id, reason } };
  }
  if (op === "add") {
    const parts = rest.split("|");
    if (parts.length !== 3) return { kind: "error", message: "Usage: /memory add <id> | <path>[,<path>...] | <statement>" };
    const id = parts[0].trim();
    const paths = normalizeScopePaths(parts[1].split(",").map((item) => item.trim()));
    const statement = normalizeStatement(parts[2]);
    if (!ID_RE.test(id) || !paths || !statement) {
      return { kind: "error", message: "Usage: /memory add <id> | <path>[,<path>...] | <statement>" };
    }
    return { kind: "action", action: { kind: "add", id, paths, statement } };
  }
  return { kind: "help" };
}
function reviewState(proposal, extra = {}) {
  return Object.freeze({ proposal, ...extra });
}
function stepReview(state, event) {
  if (!state || !event) return state;
  if (state.status === REVIEW.AWAITING_FORM) {
    if (event.type === "form_opened") return reviewState(state.proposal, { status: REVIEW.AWAITING_USER, formId: event.formId });
    if (event.type === "form_failed") return reviewState(state.proposal, { status: REVIEW.FAILED, reason: event.reason });
    if (event.type === "cancelled") return reviewState(state.proposal, { status: REVIEW.CANCELLED, reason: event.reason });
  } else if (state.status === REVIEW.AWAITING_USER) {
    if (event.type === "answer") {
      return event.approved
        ? reviewState(state.proposal, { status: REVIEW.APPROVED, formId: state.formId })
        : reviewState(state.proposal, { status: REVIEW.DENIED, formId: state.formId, reason: "denied_by_user" });
    }
    if (event.type === "timed_out") return reviewState(state.proposal, { status: REVIEW.EXPIRED, formId: state.formId, reason: "timed_out" });
    if (event.type === "cancelled") return reviewState(state.proposal, { status: REVIEW.CANCELLED, formId: state.formId, reason: event.reason });
  } else if (state.status === REVIEW.APPROVED) {
    if (event.type === "base_changed") return reviewState(state.proposal, { status: REVIEW.STALE, formId: state.formId, reason: "base_changed" });
    if (event.type === "committed") {
      return reviewState(state.proposal, { status: REVIEW.COMMITTED, formId: state.formId, revision: event.revision, digest: event.digest });
    }
    if (event.type === "persist_failed") return reviewState(state.proposal, { status: REVIEW.FAILED, formId: state.formId, reason: event.reason });
  }
  return state;
}
function helpText() {
  return [
    "Usage: /memory <command>", "  list", "  show <id>", "  history [id]",
    "  add <id> | <path>[,<path>...] | <statement>", "  revoke <id> | <reason>", "  restore <id>",
    "Mutations open a native review form and commit only after explicit approval.",
  ].join("\n");
}
function formatList(prepared, state) {
  const suffix = prepared.mode === OPTIONAL_MEMORY_MODE.MEMORY_ONLY ? " (process memory only; trusted account scope unavailable)" : "";
  const lines = [`Memory mode: ${prepared.mode}${suffix}`, `Revision: ${state.revision}`, `Current decisions (${state.current.length}):`];
  if (state.current.length === 0) lines.push("(none)");
  for (const entry of state.current) lines.push(`- ${entry.id} v${entry.version} [${entry.scope.join(", ")}]: ${entry.statement}`);
  return boundMessage(lines.join("\n"));
}
function archiveTail(entry) {
  return entry.status === "revoked"
    ? `revoked at revision ${entry.revokedAtRevision}; reason: ${entry.revokeReason}`
    : `superseded at revision ${entry.supersededAtRevision} by v${entry.supersededByVersion}`;
}
function formatShow(state, id) {
  const lines = [];
  const current = state.current.find((entry) => entry.id === id);
  if (current) {
    lines.push(`Current: ${id} v${current.version} at revision ${current.revision}`,
      `Scope: ${current.scope.join(", ")}`, `Statement: ${current.statement}`);
  } else lines.push(`Current: ${id} is not current`);
  const archived = [...state.superseded, ...state.revoked].filter((entry) => entry.id === id)
    .sort((a, b) => a.version - b.version || a.revision - b.revision);
  if (archived.length === 0) lines.push("Archived versions: none");
  else {
    lines.push(`Archived versions (${archived.length}):`);
    for (const entry of archived) {
      lines.push(`- ${entry.status} v${entry.version} at revision ${entry.revision} (${archiveTail(entry)})`,
        `  Scope: ${entry.scope.join(", ")}`, `  Statement: ${entry.statement}`);
    }
  }
  return boundMessage(lines.join("\n"));
}
function formatHistory(state, id) {
  const archived = [...state.superseded, ...state.revoked].filter((entry) => !id || entry.id === id)
    .sort((a, b) => a.id.localeCompare(b.id) || a.version - b.version || a.revision - b.revision);
  if (archived.length === 0) return id ? `No archived versions for ${id}.` : "No archived memory versions.";
  const lines = [`Archived memory versions (${archived.length}):`];
  for (const entry of archived) {
    lines.push(`- ${entry.id} ${entry.status} v${entry.version} r${entry.revision} (${archiveTail(entry)}) [${entry.scope.join(", ")}]: ${entry.statement}`);
  }
  return boundMessage(lines.join("\n"));
}
function readEnv(name) {
  try {
    const env = globalThis.process && globalThis.process.env;
    const raw = env ? env[name] : undefined;
    return typeof raw === "string" ? raw : null;
  } catch {
    return null;
  }
}
function readAccountScopeToken() {
  const raw = readEnv(ACCOUNT_SCOPE_ENV);
  return raw !== null && SCOPE_TOKEN_RE.test(raw) ? raw : null;
}
function normalizeDirectory(raw) {
  const value = normalizePathKey(raw);
  return value ? value : null;
}
async function resolveScope(ctx, sessionID) {
  if (typeof sessionID !== "string" || !validString(sessionID, 128)) return { ok: false, message: "Session binding is unavailable." };
  const location = ctx.location;
  if (!location || typeof location !== "object" || Array.isArray(location)) {
    return { ok: false, message: "Workspace location is unavailable; no memory operation was performed." };
  }
  const directory = normalizeDirectory(location.directory);
  const project = location.project && typeof location.project === "object" && !Array.isArray(location.project) ? location.project : null;
  if (!directory || !project || typeof project.id !== "string" || !validString(project.id, 1024)) {
    return { ok: false, message: "Trusted workspace/project scope is unavailable; no memory operation was performed." };
  }
  if (typeof ctx.session?.get !== "function") return { ok: false, message: "Session scope verification is unavailable." };
  let session;
  try {
    session = await ctx.session.get({ sessionID });
  } catch {
    return { ok: false, message: "Session scope verification failed; no memory operation was performed." };
  }
  if (!session || typeof session !== "object" || Array.isArray(session) || session.id !== sessionID ||
      !session.location || typeof session.location !== "object" || Array.isArray(session.location)) {
    return { ok: false, message: "Session scope does not match; no memory operation was performed." };
  }
  const sessionDirectory = normalizeDirectory(session.location.directory);
  if (!sessionDirectory || sessionDirectory !== directory) {
    return { ok: false, message: "Session/workspace scope mismatch; no memory operation was performed." };
  }
  if (typeof session.projectID !== "string" || session.projectID.length === 0 || session.projectID !== project.id) {
    return { ok: false, message: "Session/project scope mismatch; no memory operation was performed." };
  }
  if (
    typeof session.location.workspaceID === "string" &&
    typeof location.workspaceID === "string" &&
    session.location.workspaceID !== location.workspaceID
  ) {
    return { ok: false, message: "Session/workspace identity mismatch; no memory operation was performed." };
  }
  const workspaceCore = {
    directory, projectID: project.id,
    projectDirectory: normalizeDirectory(project.directory) || "",
    projectCanonical: normalizeDirectory(project.canonical) || "",
    workspaceID: typeof location.workspaceID === "string" && validString(location.workspaceID, 1024) ? location.workspaceID : "",
  };
  const workspace = sha256Hex(canonicalJson(workspaceCore));
  const accountToken = readAccountScopeToken();
  const account = accountToken ? sha256Hex(`account:${accountToken}`) : "unbound";
  const storage = ctx.storage;
  const storageAvailable = Boolean(storage && typeof storage.get === "function" && typeof storage.set === "function");
  const mode = accountToken && storageAvailable ? OPTIONAL_MEMORY_MODE.DURABLE : OPTIONAL_MEMORY_MODE.MEMORY_ONLY;
  const scope = { account, session: sha256Hex(`session:${sessionID}`), workspace };
  const storageKey = `memory:v1:${sha256Hex(canonicalJson(scope))}`;
  return { ok: true, sessionID, directory, mode, scope, storageKey, storage: mode === OPTIONAL_MEMORY_MODE.DURABLE ? storage : null };
}
function createScopeLocks() {
  const tails = new Map();
  return async function withScopeLock(key, task) {
    const previous = tails.get(key) ?? Promise.resolve();
    let release;
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    const tail = previous.then(() => gate);
    tails.set(key, tail);
    await previous;
    try {
      return await task();
    } finally {
      release();
      if (tails.get(key) === tail) tails.delete(key);
    }
  };
}
function createMemoryStore() {
  const memoryStates = new Map();
  const withScopeLock = createScopeLocks();
  return {
    withScopeLock,
    async load(prepared) {
      if (prepared.mode === OPTIONAL_MEMORY_MODE.DURABLE) {
        let raw;
        try { raw = await prepared.storage.get(prepared.storageKey); }
        catch { throw new Error("Memory storage is unavailable; no memory operation was performed."); }
        if (raw === undefined || raw === null) return emptyState(prepared.scope);
        const validated = validateState(raw, prepared.scope);
        if (!validated) throw new Error("Stored memory failed integrity verification; refusing to use or overwrite it.");
        return validated;
      }
      const existing = memoryStates.get(prepared.storageKey);
      return existing ? cloneJson(existing) : emptyState(prepared.scope);
    },
    async commit(prepared, nextState) {
      if (prepared.mode === OPTIONAL_MEMORY_MODE.DURABLE) {
        try { await prepared.storage.set(prepared.storageKey, nextState); }
        catch { throw new Error("Memory storage set failed; the commit is not reported as successful."); }
        let reopened;
        try { reopened = await prepared.storage.get(prepared.storageKey); }
        catch { throw new Error("Memory write completed, but read-back failed; the stored value may be present and is not rolled back."); }
        const verified = validateState(reopened, prepared.scope);
        if (!verified) {
          throw new Error("Memory write completed, but read-back failed integrity verification; the stored value may be present and is not rolled back.");
        }
        if (verified.revision !== nextState.revision || verified.digest !== nextState.digest) {
          throw new Error("Memory write completed, but read-back showed a different state; concurrent or external changes may have won.");
        }
        return;
      }
      if (memoryStates.size >= OPTIONAL_MEMORY_LIMITS.maxMemoryOnlyScopes && !memoryStates.has(prepared.storageKey)) {
        const oldest = memoryStates.keys().next().value;
        if (oldest !== undefined) memoryStates.delete(oldest);
      }
      memoryStates.set(prepared.storageKey, cloneJson(nextState));
    },
    clear() { memoryStates.clear(); },
  };
}
function reviewFailureMessage(status) {
  if (status === REVIEW.DENIED) return "Decision memory change was denied; nothing changed.";
  if (status === REVIEW.EXPIRED) return "Decision memory review timed out; nothing changed.";
  if (status === REVIEW.CANCELLED) return "Decision memory review was cancelled; nothing changed.";
  if (status === REVIEW.STALE) return "Decision memory changed before approval; nothing was committed.";
  return "Decision memory change was not approved; nothing changed.";
}
async function runMemoryCommand(rawInput, prepared, store, activeForms, isDisposed) {
  if (!rawInput || typeof rawInput !== "object") throw new Error("Memory command input is invalid.");
  const parsed = parseCommand(rawInput.text);
  if (parsed.kind === "help") throw new Error(helpText());
  if (parsed.kind === "error") throw new Error(parsed.message);
  const state = await store.load(prepared);
  if (parsed.kind === "list") throw new Error(formatList(prepared, state));
  if (parsed.kind === "show") throw new Error(formatShow(state, parsed.id));
  if (parsed.kind === "history") throw new Error(formatHistory(state, parsed.id));

  const action = parsed.action;
  const preview = planAction(state, action, ZERO_DIGEST);
  if (!preview.ok) throw new Error(planFailureMessage(preview.reason));

  const nonce = randomBytes(16).toString("hex");
  const proposalCore = {
    schema: REVIEW_SCHEMA,
    workspace: prepared.scope.workspace,
    session: prepared.scope.session,
    account: prepared.scope.account,
    baseRevision: state.revision,
    baseDigest: state.digest,
    action,
    nonce,
  };
  const proposalDigest = sha256Hex(canonicalJson(proposalCore));
  let current = reviewState({ proposalDigest, baseRevision: state.revision, baseDigest: state.digest, action }, { status: REVIEW.AWAITING_FORM });

  let form;
  try {
    form = await prepared.ctx.session.form.create({
      sessionID: prepared.sessionID,
      title: "Review project decision memory",
      metadata: { schema: REVIEW_SCHEMA, proposalDigest, action: action.kind },
      fields: [
        {
          key: "approve",
          type: "boolean",
          title: "Approve this exact memory change?",
          description: preview.summary,
          required: true,
        },
      ],
    });
  } catch {
    current = stepReview(current, { type: "form_failed", reason: "form_create_failed" });
    throw new Error("Could not open the native review form; nothing changed.");
  }
  if (!form || typeof form !== "object" || typeof form.id !== "string" || !form.id) {
    throw new Error("The native review form did not return an identifier; nothing changed.");
  }
  activeForms.set(form.id, prepared.sessionID);
  current = stepReview(current, { type: "form_opened", formId: form.id });
  const deadline = Date.now() + OPTIONAL_MEMORY_LIMITS.formTimeoutMs;
  try {
    while (current.status === REVIEW.AWAITING_USER) {
      if (isDisposed()) {
        current = stepReview(current, { type: "cancelled", reason: "plugin_disposed" });
        break;
      }
      if (Date.now() > deadline) {
        current = stepReview(current, { type: "timed_out" });
        try {
          await prepared.ctx.session.form.cancel({ sessionID: prepared.sessionID, formID: form.id, message: "Memory review timed out" });
        } catch {}
        break;
      }
      let detail;
      try {
        detail = await prepared.ctx.session.form.get({ sessionID: prepared.sessionID, formID: form.id });
      } catch {
        current = stepReview(current, { type: "cancelled", reason: "form_unavailable" });
        break;
      }
      if (!detail || typeof detail !== "object" || detail.id !== form.id || detail.sessionID !== prepared.sessionID ||
          detail.metadata?.schema !== REVIEW_SCHEMA || detail.metadata?.proposalDigest !== proposalDigest) {
        current = stepReview(current, { type: "cancelled", reason: "form_binding_mismatch" });
        break;
      }
      const status = detail.state?.status;
      if (status === "pending") {
        await delay(OPTIONAL_MEMORY_LIMITS.formPollMs);
        continue;
      }
      if (status === "answered") {
        current = stepReview(current, { type: "answer", approved: detail.state.answer?.approve === true });
      } else {
        const reason = status === "cancelled" && typeof detail?.state?.message === "string" ? detail.state.message : "form_cancelled";
        current = stepReview(current, { type: "cancelled", reason });
      }
    }
  } finally {
    activeForms.delete(form.id);
  }
  if (current.status !== REVIEW.APPROVED) throw new Error(reviewFailureMessage(current.status));

  const outcome = await store.withScopeLock(prepared.storageKey, async () => {
    if (isDisposed()) return { status: "disposed" };
    const latest = await store.load(prepared);
    if (latest.revision !== state.revision || latest.digest !== state.digest) return { status: "stale" };
    const applied = planAction(latest, action, proposalDigest);
    if (!applied.ok) return { status: "invalid", reason: applied.reason };
    if (applied.summary !== preview.summary) return { status: "stale" };
    try {
      await store.commit(prepared, applied.state);
    } catch (error) {
      return { status: "commit_failed", error };
    }
    return { status: "committed", state: applied.state };
  });
  if (outcome.status === "disposed") throw new Error("Memory plugin is disposing; nothing was committed.");
  if (outcome.status === "stale") {
    current = stepReview(current, { type: "base_changed" });
    throw new Error(reviewFailureMessage(current.status));
  }
  if (outcome.status === "invalid") throw new Error(planFailureMessage(outcome.reason));
  if (outcome.status === "commit_failed") {
    current = stepReview(current, { type: "persist_failed", reason: "commit_failed" });
    throw outcome.error;
  }
  current = stepReview(current, { type: "committed", revision: outcome.state.revision, digest: outcome.state.digest });
  return undefined;
}
export function createMemoryHooks(ctx) {
  // Stock optional entry supplies only a sanitized location view and composes hook
  // maps; memory deliberately returns no hooks so nothing injects or mutates turns.
  void ctx;
  return Object.freeze({});
}
export default {
  id: "athelia.ief.memory",
  async setup(ctx) {
    if (readEnv(LOADER_TRUST_ENV) !== "1") {
      throw new TypeError("memory plugin requires the loader trust gate");
    }
    if (
      !ctx ||
      typeof ctx !== "object" ||
      typeof ctx.command?.transform !== "function" ||
      typeof ctx.session?.get !== "function" ||
      typeof ctx.session?.form?.create !== "function" ||
      typeof ctx.session?.form?.get !== "function" ||
      typeof ctx.session?.form?.cancel !== "function"
    ) {
      throw new TypeError("memory plugin requires supported OpenCode command, session and form APIs");
    }
    const store = createMemoryStore();
    const activeForms = new Map();
    let disposed = false;
    const commandRegistration = await ctx.command.transform((editor) => {
      editor.add({
        name: "memory",
        description: "review, supersede, revoke or restore project decision memory",
        execute: async (input) => {
          if (disposed) throw new Error("Memory plugin is disposed.");
          if (!input || typeof input !== "object" || typeof input.sessionID !== "string") {
            throw new Error("Memory command session binding is invalid.");
          }
          if (typeof input.prompt?.text !== "string") throw new Error("Memory command input is invalid.");
          const resolved = await resolveScope(ctx, input.sessionID);
          if (!resolved.ok) throw new Error(resolved.message);
          const prepared = { ...resolved, ctx };
          await runMemoryCommand({ text: input.prompt.text }, prepared, store, activeForms, () => disposed);
        },
      });
    });
    return async () => {
      disposed = true;
      for (const [formId, sessionID] of [...activeForms.entries()]) {
        try {
          await ctx.session.form.cancel({ sessionID, formID: formId, message: "Memory plugin disposed" });
        } catch {}
      }
      activeForms.clear();
      store.clear();
      try {
        await commandRegistration?.dispose?.();
      } catch {}
    };
  },
};
