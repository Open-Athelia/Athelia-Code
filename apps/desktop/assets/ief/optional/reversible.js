// Athelia optional IEF reversible exact-duplicate context suppression (opt-in, memory-only).
//
// Loaded by entry.js only when the managed-sidecar host loader set the per-spawn marker
// ATHELIA_IEF_REVERSIBLE_CONTEXT_READY=1 (after host opt-in and verification of the
// host-derived account scope), and only while the current workspace is trusted by the
// host-published app-owned trust snapshot. Default off: without the loader marker or a
// valid account scope this module registers no hooks and mutates nothing.
//
// Conservative first MVP:
//   - only exact duplicate complete `read` observations in the current user turn
//     (after the latest real user message) are eligible;
//   - earlier duplicates become bounded markers referencing the latest full observation;
//   - every current-turn tool part must be one of read/glob/grep and have a valid
//     host-observed descriptor; any other/missing/partial/error/masked/truncated tool
//     observation makes the whole request fall back unchanged;
//   - any non-read-only tool event invalidates the workspace descriptor revision;
//   - descriptors are bound to account + workspace + session + prompt message id;
//   - original request objects and native transcript are untouched; the request is only
//     mutated after an exact in-memory restore check succeeds, and any uncertainty/error
//     leaves the original request unchanged;
//   - no raw prompt/result text is retained in diagnostics or emitted anywhere.
import { createHash } from "node:crypto";
import { readFileSync, realpathSync, statSync } from "node:fs";
import pathModule from "node:path";
import { isDeepStrictEqual } from "node:util";
import {
  OPTIONAL_CONTEXT_BINDING_SCHEMA,
  prepareReversibleContext,
  restorePreparedContext,
} from "./context.js";
import {
  memoryScopeBinding,
  readMemoryAccountScope,
  reversibleLoaderMarked,
  workspaceIsTrusted,
} from "./trust-gate.js";

export const REVERSIBLE_SCHEMA = "athelia.ief.optional.reversible.v1";
export const REVERSIBLE_READY_ENV = "ATHELIA_IEF_REVERSIBLE_CONTEXT_READY";
export const REVERSIBLE_LIMITS = Object.freeze({
  maxSessions: 32,
  maxDescriptorsPerTurn: 64,
  maxPendingReads: 64,
  maxSeenCallIds: 256,
  maxReasons: 32,
});

const APPROVED_READ_ONLY_TOOLS = new Set(["read", "glob", "grep"]);
const DESCRIPTOR_TOOLS = new Set(["read"]);
const MAX_FRESH_READ_BYTES = 131072;
const SAFE_REASON = /^[a-z0-9_]{1,64}$/;
const states = new WeakMap();

function isPlainObject(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function validString(value, max) {
  return typeof value === "string" && value.length > 0 && value.length <= max && !value.includes("\u0000");
}

function safeReason(reason) {
  return typeof reason === "string" && SAFE_REASON.test(reason) ? reason : "unknown";
}

function normalizeIdentityPath(raw) {
  if (!validString(raw, 1024) || raw.includes("\r") || raw.includes("\n")) return null;
  const slashed = raw.replaceAll("\\", "/");
  if (slashed === "." || slashed.length === 0) return null;
  return slashed;
}

function workspaceIdentity(factoryContext) {
  const location = factoryContext && typeof factoryContext === "object" ? factoryContext.location : null;
  if (!location || typeof location !== "object") return null;
  const directory = typeof location.directory === "string" ? location.directory : null;
  if (!validString(directory, 4096) || directory.includes("\u0000")) return null;
  const workspaceID = typeof location.workspaceID === "string" && location.workspaceID.length <= 1024 ? location.workspaceID : "";
  const project = location.project && typeof location.project === "object" ? location.project : null;
  const projectID = project && typeof project.id === "string" && project.id.length <= 1024 ? project.id : "";
  const normalized = directory.replaceAll("\\", "/");
  const lower = process.platform === "win32" || /^[A-Za-z]:\//.test(normalized);
  const keyPath = lower ? normalized.toLowerCase() : normalized;
  return Object.freeze({ directory, key: `${keyPath}\u0000${workspaceID}\u0000${projectID}` });
}

function initialCounters() {
  return {
    prompts: 0,
    contexts: 0,
    contextsChanged: 0,
    contextsFallback: 0,
    toolBefore: 0,
    toolAfter: 0,
    readsObserved: 0,
    descriptorsRecorded: 0,
    invalidations: 0,
    replacements: 0,
    bytesSaved: 0,
    fallbacksByReason: Object.create(null),
  };
}

function recordFallback(state, reason) {
  state.counters.contextsFallback += 1;
  const key = safeReason(reason);
  if (hasOwn(state.counters.fallbacksByReason, key)) {
    state.counters.fallbacksByReason[key] += 1;
  } else if (Object.keys(state.counters.fallbacksByReason).length < REVERSIBLE_LIMITS.maxReasons) {
    state.counters.fallbacksByReason[key] = 1;
  } else {
    state.counters.fallbacksByReason.other = (state.counters.fallbacksByReason.other || 0) + 1;
  }
}

function createState(factoryContext) {
  // All three host conditions are required: explicit loader marker, matching host-derived
  // account scope snapshot, and trusted workspace snapshot.
  if (!reversibleLoaderMarked()) return null;
  const accountScope = readMemoryAccountScope();
  if (!accountScope) return null;
  if (memoryScopeBinding(accountScope) === null) return null;
  const workspace = workspaceIdentity(factoryContext);
  if (!workspace || !workspaceIsTrusted(workspace.directory)) return null;
  return {
    accountScope,
    workspace,
    revision: 1,
    nextSequence: 1,
    sessions: new Map(),
    counters: initialCounters(),
    lastFallbackReason: null,
  };
}

function environmentStillValid(state) {
  try {
    if (!reversibleLoaderMarked()) return false;
    if (readMemoryAccountScope() !== state.accountScope) return false;
    if (memoryScopeBinding(state.accountScope) === null) return false;
    return workspaceIsTrusted(state.workspace.directory);
  } catch {
    return false;
  }
}

function invalidateEnvironment(state) {
  state.sessions.clear();
  state.revision += 1;
  state.counters.invalidations += 1;
}

function sessionKey(state, sessionID) {
  return `${state.accountScope}\u0000${state.workspace.key}\u0000${sessionID}`;
}

function touchSession(state, sessionID) {
  const key = sessionKey(state, sessionID);
  let session = state.sessions.get(key);
  if (session) {
    state.sessions.delete(key);
    state.sessions.set(key, session);
    return session;
  }
  if (state.sessions.size >= REVERSIBLE_LIMITS.maxSessions) {
    const oldest = state.sessions.keys().next().value;
    if (oldest !== undefined) state.sessions.delete(oldest);
  }
  session = {
    sessionID,
    promptMessageID: null,
    descriptors: new Map(),
    freshById: new Map(),
    pending: new Map(),
    seenCallIds: new Map(),
  };
  state.sessions.set(key, session);
  return session;
}

function rememberCallId(session, callId) {
  session.seenCallIds.delete(callId);
  session.seenCallIds.set(callId, true);
  while (session.seenCallIds.size > REVERSIBLE_LIMITS.maxSeenCallIds) {
    const oldest = session.seenCallIds.keys().next().value;
    if (oldest === undefined) break;
    session.seenCallIds.delete(oldest);
  }
}

function invalidateWorkspace(state, reason, session) {
  state.revision += 1;
  state.counters.invalidations += 1;
  for (const entry of state.sessions.values()) {
    entry.descriptors.clear();
    entry.freshById.clear();
  }
  if (session && session.pending.size > 0) {
    // Pending reads from before the invalidation are no longer eligible; their
    // later execute.after event sees a revision mismatch and records nothing.
  }
  const key = safeReason(reason);
  state.counters.fallbacksByReason[`invalidated_${key}`] =
    (state.counters.fallbacksByReason[`invalidated_${key}`] || 0) + 1;
}

function eventIdentity(event) {
  if (!isPlainObject(event)) return null;
  if (!validString(event.sessionID, 256)) return null;
  if (!validString(event.id, 256)) return null;
  if (!validString(event.tool, 128)) return null;
  return { sessionID: event.sessionID, callId: event.id, toolKey: event.tool.toLowerCase() };
}

function completeReadResult(event) {
  if (event.status !== "completed") return false;
  if (!isPlainObject(event.result)) return false;
  const output = event.result.output;
  if (!isPlainObject(output) || output.type !== "text") return false;
  if (output.offset !== 1) return false;
  if (typeof output.content !== "string") return false;
  if (output.next !== undefined) return false;
  const metadata = isPlainObject(event.result.metadata) ? event.result.metadata : null;
  if (metadata && (metadata.truncated === true || metadata.masked === true || metadata.error === true)) return false;
  return true;
}

function onPrompt(state, event) {
  state.counters.prompts += 1;
  try {
    if (!environmentStillValid(state)) {
      invalidateEnvironment(state);
      return undefined;
    }
    if (!isPlainObject(event) || !validString(event.sessionID, 256)) return undefined;
    const session = touchSession(state, event.sessionID);
    session.promptMessageID = validString(event.messageID, 256) ? event.messageID : null;
    session.descriptors.clear();
    session.freshById.clear();
    session.pending.clear();
  } catch {
    state.lastFallbackReason = "prompt_internal_error";
  }
  return undefined;
}

function onToolBefore(state, event) {
  state.counters.toolBefore += 1;
  try {
    const identity = eventIdentity(event);
    if (!identity) return undefined;
    if (!environmentStillValid(state)) {
      invalidateEnvironment(state);
      return undefined;
    }
    const session = touchSession(state, identity.sessionID);
    if (!APPROVED_READ_ONLY_TOOLS.has(identity.toolKey)) {
      // Any mutating, shell, task, MCP or unknown tool makes prior read evidence in the
      // workspace conservative-invalid for this turn (and may have partial effects on error).
      invalidateWorkspace(state, "non_readonly_tool", session);
      return undefined;
    }
    if (!DESCRIPTOR_TOOLS.has(identity.toolKey)) return undefined;
    if (session.pending.has(identity.callId) || session.seenCallIds.has(identity.callId)) {
      invalidateWorkspace(state, "replayed_call", session);
      return undefined;
    }
    if (session.pending.size >= REVERSIBLE_LIMITS.maxPendingReads) {
      invalidateWorkspace(state, "pending_limit", session);
      return undefined;
    }
    const rawPath = isPlainObject(event.input) && typeof event.input.path === "string" ? event.input.path : null;
    const path = rawPath === null ? null : normalizeIdentityPath(rawPath);
    if (!path) {
      invalidateWorkspace(state, "invalid_read_path", session);
      return undefined;
    }
    rememberCallId(session, identity.callId);
    session.pending.set(identity.callId, {
      toolKey: identity.toolKey,
      path,
      sequence: state.nextSequence++,
      revision: state.revision,
    });
  } catch {
    state.lastFallbackReason = "tool_before_internal_error";
  }
  return undefined;
}

function onToolAfter(state, event) {
  state.counters.toolAfter += 1;
  try {
    const identity = eventIdentity(event);
    if (!identity) return undefined;
    if (!environmentStillValid(state)) {
      invalidateEnvironment(state);
      return undefined;
    }
    const session = touchSession(state, identity.sessionID);
    if (!APPROVED_READ_ONLY_TOOLS.has(identity.toolKey)) {
      invalidateWorkspace(state, "mutation_or_unknown_after", session);
      return undefined;
    }
    if (!DESCRIPTOR_TOOLS.has(identity.toolKey)) return undefined;
    const pending = session.pending.get(identity.callId);
    if (!pending) return undefined;
    session.pending.delete(identity.callId);
    if (pending.toolKey !== identity.toolKey) {
      invalidateWorkspace(state, "tool_identity_mismatch", session);
      return undefined;
    }
    if (pending.revision !== state.revision) return undefined;
    state.counters.readsObserved += 1;
    if (!completeReadResult(event)) return undefined;
    if (session.descriptors.size >= REVERSIBLE_LIMITS.maxDescriptorsPerTurn) {
      invalidateWorkspace(state, "descriptor_limit", session);
      return undefined;
    }
    const descriptor = Object.freeze({
      identity: `read:${pending.path}`,
      revision: pending.revision,
      sequence: pending.sequence,
      authorized: true,
      readOnly: true,
      complete: true,
      masked: false,
      truncated: false,
      error: false,
    });
    session.descriptors.set(identity.callId, descriptor);
    session.freshById.set(identity.callId, Object.freeze({
      path: pending.path,
      sha256: createHash("sha256").update(event.result.output.content, "utf8").digest("hex"),
    }));
    state.counters.descriptorsRecorded += 1;
  } catch {
    state.lastFallbackReason = "tool_after_internal_error";
  }
  return undefined;
}

function workspaceRelativeFile(root, rawPath) {
  try {
    const rootReal = realpathSync.native ? realpathSync.native(root) : realpathSync(root);
    if (!statSync(rootReal).isDirectory()) return null;
    const target = pathModule.isAbsolute(rawPath)
      ? pathModule.resolve(rawPath)
      : pathModule.resolve(rootReal, rawPath);
    const real = realpathSync.native ? realpathSync.native(target) : realpathSync(target);
    const rel = pathModule.relative(rootReal, real);
    if (rel === "" || rel === ".." || rel.startsWith(".." + pathModule.sep) || pathModule.isAbsolute(rel)) {
      return null;
    }
    const meta = statSync(real);
    if (!meta.isFile() || meta.size > MAX_FRESH_READ_BYTES) return null;
    return real;
  } catch {
    return null;
  }
}

function observationsStillFresh(state, session) {
  if (session.descriptors.size < 2) return true;
  const identities = new Map();
  for (const descriptor of session.descriptors.values()) {
    identities.set(descriptor.identity, (identities.get(descriptor.identity) || 0) + 1);
  }
  let hasDuplicatePath = false;
  for (const count of identities.values()) {
    if (count > 1) {
      hasDuplicatePath = true;
      break;
    }
  }
  if (!hasDuplicatePath) return true;
  if (session.freshById.size !== session.descriptors.size) return false;
  for (const [callId] of session.descriptors) {
    const fresh = session.freshById.get(callId);
    if (!fresh) return false;
    const file = workspaceRelativeFile(state.workspace.directory, fresh.path);
    if (!file) return false;
    try {
      const current = readFileSync(file);
      const digest = createHash("sha256").update(current).digest("hex");
      if (digest !== fresh.sha256) return false;
    } catch {
      return false;
    }
  }
  return true;
}

function latestRealUserId(messages) {
  let latest = null;
  let count = 0;
  for (const message of messages) {
    if (message === null || typeof message !== "object" || Array.isArray(message)) {
      return { ok: false, reason: "message_shape_invalid" };
    }
    if (message.role !== "user") continue;
    if (!validString(message.id, 256)) return { ok: false, reason: "user_message_id_invalid" };
    latest = message.id;
    count += 1;
  }
  return count > 0 ? { ok: true, id: latest } : { ok: false, reason: "no_current_user" };
}

function buildBinding(state, session, event) {
  if (!Array.isArray(event.messages) || event.messages.length === 0) return { ok: false, reason: "messages_missing" };
  const user = latestRealUserId(event.messages);
  if (!user.ok) return user;
  if (!session.promptMessageID || user.id !== session.promptMessageID) {
    return { ok: false, reason: "binding_turn_mismatch" };
  }
  const observations = {};
  let count = 0;
  for (const [callId, descriptor] of session.descriptors) {
    if (count >= REVERSIBLE_LIMITS.maxDescriptorsPerTurn) return { ok: false, reason: "descriptor_limit" };
    if (!validString(callId, 256)) continue;
    observations[callId] = descriptor;
    count += 1;
  }
  return {
    ok: true,
    binding: {
      schema: OPTIONAL_CONTEXT_BINDING_SCHEMA,
      sessionID: event.sessionID,
      turnID: user.id,
      revision: state.revision,
      noInterveningChanges: true,
      observations,
    },
  };
}

function onContext(state, event) {
  state.counters.contexts += 1;
  const fallback = (reason) => {
    state.lastFallbackReason = safeReason(reason);
    recordFallback(state, reason);
    return undefined;
  };
  try {
    if (!environmentStillValid(state)) {
      invalidateEnvironment(state);
      return fallback("trust_or_account_unavailable");
    }
    if (!isPlainObject(event) || !validString(event.sessionID, 256)) return fallback("context_event_invalid");
    const session = state.sessions.get(sessionKey(state, event.sessionID));
    if (!session) return fallback("no_session_binding");
    const built = buildBinding(state, session, event);
    if (!built.ok) return fallback(built.reason);
    if (!observationsStillFresh(state, session)) {
      session.descriptors.clear();
      session.freshById.clear();
      return fallback("external_or_freshness_uncertain");
    }
    const prep = prepareReversibleContext(event, built.binding);
    if (!prep || prep.changed !== true || !prep.savings || prep.savings.positive !== true) {
      return fallback(prep && prep.reason ? prep.reason : "not_changed");
    }
    if (prep.prepared === event || !Array.isArray(prep.prepared.messages)) {
      return fallback("prepared_invalid");
    }
    if (prep.replacements.length === 0 || prep.replacements.length !== prep.recovery.usedEntries) {
      return fallback("replacement_count_mismatch");
    }
    const restored = restorePreparedContext(prep);
    if (restored === null || !isDeepStrictEqual(restored, event)) {
      return fallback("restore_verification_failed");
    }
    // Single property assignment keeps failure atomic: if the event is frozen/read-only,
    // nothing changes and the original request is sent untouched.
    let applied = false;
    try {
      event.messages = prep.prepared.messages;
      applied = event.messages === prep.prepared.messages;
    } catch {
      applied = false;
    }
    if (!applied) return fallback("request_not_mutable");
    try {
      prep.recovery.release();
    } catch {}
    state.counters.contextsChanged += 1;
    state.counters.replacements += prep.replacements.length;
    state.counters.bytesSaved += prep.savings.savedBytes;
    state.lastFallbackReason = null;
  } catch {
    return fallback("context_internal_error");
  }
  return undefined;
}

function diagnostics(state) {
  const counters = state.counters;
  const fallbacks = {};
  for (const key of Object.keys(counters.fallbacksByReason).sort()) fallbacks[key] = counters.fallbacksByReason[key];
  return Object.freeze({
    schema: REVERSIBLE_SCHEMA,
    enabled: true,
    mode: "reversible_exact_duplicate_reads",
    accountBound: true,
    workspaceBound: true,
    sessionIsolated: true,
    freshnessValidation: "host_tool_events_workspace_revision_and_file_content_recheck",
    externalFileChanges: "preserved_on_content_mismatch_or_uncertainty",
    limits: REVERSIBLE_LIMITS,
    counters: Object.freeze({
      prompts: counters.prompts,
      contexts: counters.contexts,
      contextsChanged: counters.contextsChanged,
      contextsFallback: counters.contextsFallback,
      toolBefore: counters.toolBefore,
      toolAfter: counters.toolAfter,
      readsObserved: counters.readsObserved,
      descriptorsRecorded: counters.descriptorsRecorded,
      invalidations: counters.invalidations,
      replacements: counters.replacements,
      bytesSaved: counters.bytesSaved,
    }),
    fallbacks: Object.freeze(fallbacks),
    lastFallbackReason: state.lastFallbackReason,
  });
}

/** Returns supported hook map; empty object when opt-in/trust/account prerequisites are absent. */
export function createReversibleHooks(factoryContext) {
  let state = null;
  try {
    state = createState(factoryContext);
  } catch {
    state = null;
  }
  if (!state) return Object.freeze({});
  const hooks = {
    session: Object.freeze({
      prompt: (event) => onPrompt(state, event),
    }),
    context: (event) => onContext(state, event),
    tool: Object.freeze({
      "execute.before": (event) => onToolBefore(state, event),
      "execute.after": (event) => onToolAfter(state, event),
    }),
  };
  Object.defineProperty(hooks, "diagnostics", {
    value: () => diagnostics(state),
    enumerable: false,
  });
  Object.freeze(hooks);
  states.set(hooks, state);
  return hooks;
}

/** Read-only counter snapshot for isolated verification; never includes prompt/tool text. */
export function readReversibleDiagnostics(hooks) {
  const state = states.get(hooks);
  if (!state) {
    return Object.freeze({ schema: REVERSIBLE_SCHEMA, enabled: false, reason: "loader_opt_in_or_trust_unavailable" });
  }
  return diagnostics(state);
}

export default createReversibleHooks;
