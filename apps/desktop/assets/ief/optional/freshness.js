// Athelia optional IEF evidence freshness module (in-memory, observation-first).
//
// This module owns only freshness observation for the opt-in optional plugin. It
// reads no files, writes nothing, persists nothing, makes no network or model
// calls, changes no permissions, and never mutates prompts, context, reasoning or
// tool inputs/results. Evidence is derived only from host tool-hook events:
// completed built-in `read` results and completed/failed mutation tool events.
//
// Live path: observation-only. `execute.before` classifies stale/replayed calls
// and records counters but never throws unless the host explicitly vouches for an
// authoritative pre-write hook through `ctx.freshness.authoritativePreWrite ===
// true` (or the exported symbol). That host capability is not supplied by stock
// OpenCode contexts, so the live optional plugin reports observation-only and
// makes no enforcement claim. When the authority gate is present, only proven
// stale or replayed built-in file-tool calls are refused before execution;
// unknown, partial, missing or unsupported evidence always follows the ordinary
// coding path.
import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
export const FRESHNESS_SCHEMA = "athelia.ief.optional.freshness.v1";
export const AUTHORITATIVE_PRE_WRITE = Symbol.for( "athelia.ief.optional.freshness.authoritativePreWrite", );
export const FRESHNESS_LIMITS = Object.freeze({ maxSessions: 16, maxEntriesPerSession: 64, maxFileBytes: 65536, maxTextBytesPerSession: 131072, maxTotalTextBytes: 262144, maxPendingCallsPerSession: 64, maxCallIdsPerSession: 256,
  maxPathBytes: 1024, maxWorkspaceBytes: 4096, maxUnavailableReasons: 32, });
export class FreshnessPreconditionError extends Error { constructor(code, message, detail = {}) { super(message);
    this.name = "FreshnessPreconditionError";
    this.code = code;
    this.path = typeof detail.path === "string" ? detail.path : null;
    this.tool = typeof detail.tool === "string" ? detail.tool : null;
    this.status = "stale";
    this.mode = "authoritative_gated"; } }
const READ_ONLY_TOOLS = new Set([ "read", "grep", "glob", "list", "ls", "skill", "question", "todowrite", "webfetch", "websearch", "web_fetch", "web_search", "classify", ]);
const KNOWN_FILE_MUTATIONS = new Set([ "edit", "write", "patch", "multiedit", "apply_patch", "notebook_edit", ]);
const PRECONDITION_TOOLS = new Set(["edit", "write", "patch"]);
const SAFE_REASON = /^[a-z0-9_]{1,64}$/;
function isPlainObject(value) { if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null; }
function hasOwn(object, key) { return Object.prototype.hasOwnProperty.call(object, key); }
function validString(value, max) { return typeof value === "string" && value.length > 0 && value.length <= max && !value.includes("\u0000"); }
function byteLength(text) { return Buffer.byteLength(text, "utf8"); }
function sha256(text) { return createHash("sha256").update(text, "utf8").digest("hex"); }
function canonicalJson(value) { if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map((item) => canonicalJson(item)).join(",")}]`;
  return `{${Object.keys(value) .sort() .map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key])}`) .join(",")}}`; }
function freezeDeep(value) { if (value === null || typeof value !== "object" || !Object.isFrozen(value)) { if (value !== null && typeof value === "object") Object.freeze(value); }
  if (value !== null && typeof value === "object") { for (const key of Object.keys(value)) { if (!Object.isFrozen(value[key])) freezeDeep(value[key]); } }
  return value; }
// Pure lexical path normalization. No filesystem access or realpath calls.
function collapsePath(raw, lower) { let rest = raw;
  let prefix = "";
  if (/^[A-Za-z]:\//.test(rest)) {
    prefix = rest.slice(0, 3);
    rest = rest.slice(3); } else if (rest.startsWith("/")) { prefix = "/";
    rest = rest.slice(1); }
  const parts = [];
  for (const segment of rest.split("/")) { if (segment === "" || segment === ".") continue;
    if (segment === "..") { if (parts.length > 0 && parts[parts.length - 1] !== "..") parts.pop();
      else if (prefix === "") parts.push("..");
      continue; }
    parts.push(segment); }
  let out = prefix + parts.join("/");
  if (out === "") out = prefix || ".";
  if (prefix && prefix !== "/" && parts.length === 0) out = prefix;
  return lower ? out.toLowerCase() : out; }
function resolveWorkspace(ctx) { if (!ctx || typeof ctx !== "object") return null;
  let location = null;
  try { location = ctx.location; } catch { return null; }
  if (!isPlainObject(location) && (location === null || typeof location !== "object")) return null;
  const directoryRaw = typeof location.directory === "string" ? location.directory : location.project && typeof location.project.directory === "string" ? location.project.directory : null;
  const workspaceID = typeof location.workspaceID === "string" && location.workspaceID.length > 0 ? location.workspaceID : null;
  const projectID = location.project && typeof location.project.id === "string" && location.project.id.length > 0 ? location.project.id : null;
  if (!workspaceID && !projectID && directoryRaw === null) return null;
  if ( directoryRaw !== null && (directoryRaw.length === 0 || directoryRaw.length > FRESHNESS_LIMITS.maxWorkspaceBytes || directoryRaw.includes("\u0000")) ) { return null; }
  const slashDirectory = directoryRaw === null ? null : directoryRaw.replaceAll("\\", "/");
  const win = slashDirectory !== null && (slashDirectory.includes("\\") ||
      /^[A-Za-z]:\//.test(slashDirectory) ||
      directoryRaw.includes("\\"));
  const directory = slashDirectory === null ? null : collapsePath(slashDirectory, win);
  const key = sha256( canonicalJson({ directory, workspaceID, projectID }), ).slice(0, 32);
  return { key, directory, win, workspaceID, projectID }; }
function normalizeToolPath(raw, workspace) { if (typeof raw !== "string") return null;
  if ( raw.length === 0 || raw.length > FRESHNESS_LIMITS.maxPathBytes || raw.includes("\u0000") || raw.includes("\r") || raw.includes("\n") ) { return null; }
  const slashed = raw.replaceAll("\\", "/");
  const win = workspace !== null && workspace.win === true ? true
      : /^[A-Za-z]:\//.test(slashed) || raw.includes("\\");
  const collapsed = collapsePath(slashed, win);
  const absolute = /^[A-Za-z]:\//.test(slashed) || slashed.startsWith("/");
  if (absolute) { if (workspace && workspace.directory) { const dir = workspace.directory;
      const boundary = dir.endsWith("/") ? dir : `${dir}/`;
      if (collapsed === dir) return null;
      if (collapsed.startsWith(boundary)) { const relative = collapsed.slice(boundary.length);
        return relative.length > 0 ? relative : null; } }
    return `@abs:${collapsed}`; }
  if (collapsed === ".") return null;
  return collapsed; }
function classifyTool(toolKey) { if (toolKey === "read") return { kind: "read" };
  if (READ_ONLY_TOOLS.has(toolKey)) return { kind: "readonly" };
  if (KNOWN_FILE_MUTATIONS.has(toolKey)) return { kind: "known_mutation" };
  // Unknown tools (includes shell/execute/codemode, task/subagent, MCP tools) may
  // write. Their completion can only produce an unknown revision, never a
  // proven path-specific stale claim.
  return { kind: "unknown_mutation" }; }
function lineParts(text) { return text === "" ? [] : text.split("\n"); }
function pageMatchesFull(fullText, startLine, pageContent) { const full = lineParts(fullText);
  const page = lineParts(pageContent);
  if (startLine < 1) return false;
  for (let index = 0; index < page.length; index += 1) { if (full[startLine - 1 + index] !== page[index]) return false; }
  return true; }
function overlapMatches(textA, startA, textB, startB) { const a = lineParts(textA);
  const b = lineParts(textB);
  if (a.length === 0 || b.length === 0) return null;
  const start = Math.max(startA, startB);
  const end = Math.min(startA + a.length - 1, startB + b.length - 1);
  if (start > end) return null;
  for (let line = start; line <= end; line += 1) { if (a[line - startA] !== b[line - startB]) return false; }
  return true; }
function extractPatchPaths(patchText) { if (typeof patchText !== "string" || patchText.length === 0) return null;
  const paths = [];
  const seen = new Set();
  for (const line of patchText.split(/\r?\n/)) { const match = /^\*\*\* (?:Add File|Update File|Delete File|Move to): (.+)$/.exec(line);
    if (!match) continue;
    const raw = match[1].trim();
    if (!raw || raw.length > FRESHNESS_LIMITS.maxPathBytes) return null;
    if (!seen.has(raw)) { seen.add(raw);
      paths.push(raw); } }
  return paths.length > 0 ? paths : null; }
function eventIdentity(event) { if (!isPlainObject(event)) return { ok: false, reason: "invalid_event" };
  const sessionId = validString(event.sessionID, 256) ? event.sessionID : null;
  if (!sessionId) return { ok: false, reason: "missing_session" };
  const callId = validString(event.id, 256) ? event.id : null;
  if (!callId) return { ok: false, reason: "missing_call_id" };
  if (!validString(event.tool, 128)) return { ok: false, reason: "missing_tool" };
  return { ok: true, sessionId, callId, toolKey: event.tool.toLowerCase(), input: isPlainObject(event.input) ? event.input : null, }; }
function initialCounters() { return { promptEvents: 0, toolBeforeEvents: 0, toolAfterEvents: 0, readResultsRecorded: 0, freshReadsRecorded: 0, partialReadsRecorded: 0, unusableReadsRecorded: 0, mutationsObserved: 0,
    unknownMutationsObserved: 0, revisionIncrements: 0, staleTransitions: 0, unknownTransitions: 0, alreadyStaleObservations: 0, alreadyUnknownObservations: 0, replayedBefore: 0, replayedAfter: 0, replayedObservations: 0,
    ignoredAfterBlocked: 0, preconditionsChecked: 0, preconditionsFresh: 0, preconditionsStale: 0, preconditionsUnknown: 0, wouldBlockObservations: 0, blockedCalls: 0, unpairedAfter: 0, pendingCleared: 0, evictedSessions: 0,
    evictedEntries: 0, byteBudgetFallbacks: 0, unavailableSignals: 0, internalErrors: 0, }; }
function isAuthoritativePreWrite(ctx) { if (!ctx || typeof ctx !== "object") return false;
  try { if (ctx[AUTHORITATIVE_PRE_WRITE] === true) return true;
    if (ctx.freshness && typeof ctx.freshness === "object" && ctx.freshness.authoritativePreWrite === true) { return true; }
    if ( ctx.capabilities && typeof ctx.capabilities === "object" && ctx.capabilities.authoritativeToolPreWrite === true ) { return true; } } catch { return false; }
  return false; }
export function createFreshnessController(ctx) { const workspace = resolveWorkspace(ctx);
  const enforcementActive = workspace !== null && isAuthoritativePreWrite(ctx);
  const workspaces = new Map();
  const counters = initialCounters();
  const unavailableReasons = Object.create(null);
  let sequence = 0;
  let totalTextBytes = 0;
  function markUnavailable(reason) { counters.unavailableSignals += 1;
    const key = typeof reason === "string" && SAFE_REASON.test(reason) ? reason : "unknown";
    if (hasOwn(unavailableReasons, key)) { unavailableReasons[key] += 1; } else if (Object.keys(unavailableReasons).length < FRESHNESS_LIMITS.maxUnavailableReasons) { unavailableReasons[key] = 1; } else {
      unavailableReasons.other = (unavailableReasons.other || 0) + 1; } }
  function totalSessions() { let total = 0;
    for (const workspaceRecord of workspaces.values()) total += workspaceRecord.sessions.size;
    return total; }
  function dropEntryText(session, entry) { if (entry.text === null || entry.text === undefined) return;
    const bytes = entry.textBytes || 0;
    session.textBytes = Math.max(0, session.textBytes - bytes);
    totalTextBytes = Math.max(0, totalTextBytes - bytes);
    entry.text = null;
    entry.textBytes = 0; }
  function evictEntry(session, pathKey) { const entry = session.entries.get(pathKey);
    if (!entry) return false;
    dropEntryText(session, entry);
    session.entries.delete(pathKey);
    counters.evictedEntries += 1;
    return true; }
  function evictSession(workspaceRecord, session) { for (const entry of session.entries.values()) dropEntryText(session, entry);
    workspaceRecord.sessions.delete(session.sessionId);
    counters.evictedSessions += 1; }
  function touchSession(workspaceRecord, session) { sequence += 1;
    session.lastUsedSeq = sequence;
    workspaceRecord.lastUsedSeq = sequence; }
  function getWorkspaceRecord() { if (!workspace) return null;
    let record = workspaces.get(workspace.key);
    if (!record) { record = { key: workspace.key, revision: 1, sessions: new Map(), lastUsedSeq: 0, };
      workspaces.set(workspace.key, record); }
    return record; }
  function evictOldestSession() { let chosen = null;
    for (const workspaceRecord of workspaces.values()) { for (const session of workspaceRecord.sessions.values()) { if (chosen === null || session.lastUsedSeq < chosen.session.lastUsedSeq) { chosen = { workspaceRecord, session }; } } }
    if (chosen) evictSession(chosen.workspaceRecord, chosen.session); }
  function getSessionRecord(workspaceRecord, sessionId) { let session = workspaceRecord.sessions.get(sessionId);
    if (session) { touchSession(workspaceRecord, session);
      return session; }
    while (totalSessions() >= FRESHNESS_LIMITS.maxSessions) evictOldestSession();
    session = { sessionId, workspaceKey: workspaceRecord.key, entries: new Map(), pending: new Map(), calls: new Map(), textBytes: 0, readOrdinal: 0, lastUsedSeq: 0, };
    workspaceRecord.sessions.set(sessionId, session);
    touchSession(workspaceRecord, session);
    return session; }
  function rememberCallState(session, callId, state) { if (session.calls.has(callId)) session.calls.delete(callId);
    session.calls.set(callId, state);
    while (session.calls.size > FRESHNESS_LIMITS.maxCallIdsPerSession) { const oldest = session.calls.keys().next().value;
      if (oldest === undefined) break;
      session.calls.delete(oldest); } }
  function rememberPending(session, callId, toolKey, kind) { if (session.pending.has(callId)) session.pending.delete(callId);
    session.pending.set(callId, { tool: toolKey, kind });
    while (session.pending.size > FRESHNESS_LIMITS.maxPendingCallsPerSession) { const oldest = session.pending.keys().next().value;
      if (oldest === undefined) break;
      session.pending.delete(oldest); } }
  function oldestEntryWithText(workspaceFilter = null) { let chosen = null;
    for (const workspaceRecord of workspaces.values()) { if (workspaceFilter && workspaceRecord.key !== workspaceFilter.key) continue;
      for (const session of workspaceRecord.sessions.values()) { for (const entry of session.entries.values()) { if (entry.text === null || entry.text === undefined) continue;
          if (chosen === null || entry.lastUsedSeq < chosen.entry.lastUsedSeq) { chosen = { session, entry }; } } } }
    return chosen; }
  function makeRoomForText(session, bytes) { while (session.textBytes + bytes > FRESHNESS_LIMITS.maxTextBytesPerSession) { let oldest = null;
      for (const entry of session.entries.values()) { if (entry.text === null || entry.text === undefined) continue;
        if (oldest === null || entry.lastUsedSeq < oldest.lastUsedSeq) oldest = entry; }
      if (oldest === null) return false;
      evictEntry(session, oldest.path); }
    while (totalTextBytes + bytes > FRESHNESS_LIMITS.maxTotalTextBytes) { const oldest = oldestEntryWithText();
      if (oldest === null) return false;
      evictEntry(oldest.session, oldest.entry.path); }
    return session.textBytes + bytes <= FRESHNESS_LIMITS.maxTextBytesPerSession && totalTextBytes + bytes <= FRESHNESS_LIMITS.maxTotalTextBytes; }
  function ensureEntryCapacity(session, pathKey) { while ( !session.entries.has(pathKey) && session.entries.size >= FRESHNESS_LIMITS.maxEntriesPerSession ) { let oldest = null;
      for (const entry of session.entries.values()) { if (oldest === null || entry.lastUsedSeq < oldest.lastUsedSeq) oldest = entry; }
      if (oldest === null) break;
      evictEntry(session, oldest.path); } }
  function setEntryText(session, entry, text) { const bytes = byteLength(text);
    if (bytes > FRESHNESS_LIMITS.maxFileBytes || !makeRoomForText(session, bytes)) return false;
    entry.text = text;
    entry.textBytes = bytes;
    session.textBytes += bytes;
    totalTextBytes += bytes;
    return true; }
  function invalidateWorkspace(workspaceRecord, targetState, reason, toolKey = null) { const previousRevision = workspaceRecord.revision;
    workspaceRecord.revision += 1;
    counters.revisionIncrements += 1;
    let changed = 0;
    for (const session of workspaceRecord.sessions.values()) { for (const entry of session.entries.values()) { if (entry.state === "stale") { counters.alreadyStaleObservations += 1;
          continue; }
        if (entry.state === "unknown") { counters.alreadyUnknownObservations += 1;
          continue; }
        if (entry.state !== "fresh" && entry.state !== "partial") continue;
        dropEntryText(session, entry);
        if (targetState === "stale") { entry.state = "stale";
          entry.complete = false;
          entry.reason = reason;
          entry.staleAtRevision = previousRevision;
          entry.staleTool = toolKey;
          entry.unknownAtRevision = null;
          counters.staleTransitions += 1; } else { entry.state = "unknown";
          entry.complete = false;
          entry.reason = reason;
          entry.unknownAtRevision = previousRevision;
          entry.staleAtRevision = null;
          entry.staleTool = toolKey;
          counters.unknownTransitions += 1; }
        changed += 1; } }
    return { previousRevision, revision: workspaceRecord.revision, changed }; }
  function markPathUnknown(session, pathKey, reason) { const entry = session.entries.get(pathKey);
    if (!entry) return;
    if (entry.state === "fresh" || entry.state === "partial") { dropEntryText(session, entry);
      entry.state = "unknown";
      entry.complete = false;
      entry.reason = reason;
      entry.unknownAtRevision = entry.workspaceRevision;
      counters.unknownTransitions += 1; } else if (entry.state === "stale") { counters.alreadyStaleObservations += 1; } else if (entry.state === "unknown") { counters.alreadyUnknownObservations += 1; } }
  function existingReadRelation(entry, complete, startLine, content, hash) { if (entry.state === "fresh" && entry.complete) { if (entry.text === null) return null;
      if (complete) return entry.sha256 === hash ? "same" : "different";
      return pageMatchesFull(entry.text, startLine, content) ? "same" : "different"; }
    if (entry.state === "partial") { if (entry.text === null) return null;
      if (complete) { return pageMatchesFull(content, entry.startLine, entry.text) ? "same" : "different"; }
      if (entry.startLine === startLine) return entry.text === content ? "same" : "different";
      const overlap = overlapMatches(entry.text, entry.startLine, content, startLine);
      return overlap === false ? "different" : null; }
    return null; }
  function evaluateSinglePrecondition( workspaceRecord, sessionId, pathKey, toolKey, oldString, expectedWorkspaceRevision, ) { const session = workspaceRecord.sessions.get(sessionId) || null;
    const entry = session ? session.entries.get(pathKey) || null : null;
    const evidence = entry ? { state: entry.state, complete: entry.complete === true, workspaceRevision: entry.workspaceRevision, bytes: entry.bytes, sha256: entry.sha256, startLine: entry.startLine, endLine: entry.endLine,
          nextLine: entry.nextLine, readOrdinal: entry.readOrdinal, } : null;
    const base = { path: pathKey, tool: toolKey, sessionId, workspaceRevision: workspaceRecord.revision, expectedWorkspaceRevision: expectedWorkspaceRevision === undefined ? null : expectedWorkspaceRevision, evidence, exactMatch: null, };
    if (expectedWorkspaceRevision !== undefined && expectedWorkspaceRevision !== null) { if ( !Number.isSafeInteger(expectedWorkspaceRevision) || expectedWorkspaceRevision < 0 ) {
        return { ...base, status: "unknown", reason: "invalid_expected_revision" }; } }
    if (!entry) { if ( expectedWorkspaceRevision !== undefined && expectedWorkspaceRevision !== null && expectedWorkspaceRevision !== workspaceRecord.revision ) { return { ...base, status: "stale", reason: "workspace_revision_mismatch" }; }
      return { ...base, status: "unknown", reason: "no_evidence" }; }
    if (entry.state === "stale") { counters.alreadyStaleObservations += 1;
      return { ...base, status: "stale", reason: entry.reason || "evidence_stale", staleAtRevision: entry.staleAtRevision ?? null, }; }
    if (entry.state === "unknown") { return { ...base, status: "unknown", reason: entry.reason || "evidence_unknown", unknownAtRevision: entry.unknownAtRevision ?? null, }; }
    if (entry.state === "partial" || !entry.complete) { return { ...base, status: "unknown", reason: "partial_read" }; }
    if (entry.workspaceRevision !== workspaceRecord.revision) { return { ...base, status: "stale", reason: "workspace_revision_changed" }; }
    if ( expectedWorkspaceRevision !== undefined && expectedWorkspaceRevision !== null && expectedWorkspaceRevision !== entry.workspaceRevision ) { return { ...base, status: "stale", reason: "workspace_revision_mismatch" }; }
    if (toolKey === "edit") { if (typeof oldString !== "string" || oldString.length === 0) { return { ...base, status: "unknown", reason: "missing_edit_old_string" }; }
      if (entry.text === null) { return { ...base, status: "unknown", reason: "evidence_text_unavailable" }; }
      const normalized = oldString.replaceAll("\r\n", "\n");
      if (!entry.text.includes(normalized)) { return { ...base, status: "unknown", reason: "old_string_not_observed_exactly", exactMatch: false, }; }
      return { ...base, status: "fresh", reason: "evidence_current", exactMatch: true }; }
    return { ...base, status: "fresh", reason: "evidence_current" }; }
  function tallyPrecondition(result) { counters.preconditionsChecked += 1;
    if (result.status === "fresh") counters.preconditionsFresh += 1;
    else if (result.status === "stale") counters.preconditionsStale += 1;
    else counters.preconditionsUnknown += 1;
    return result; }
  function evaluateMutationPrecondition(workspaceRecord, sessionId, toolKey, input, expectedWorkspaceRevision) { if (!workspace || !PRECONDITION_TOOLS.has(toolKey)) { return tallyPrecondition({ status: "unknown",
        reason: "unsupported_precondition_tool", path: null, tool: toolKey, sessionId, workspaceRevision: workspaceRecord.revision, evidence: null, exactMatch: null, }); }
    if (toolKey === "edit" || toolKey === "write") { const rawPath = input && typeof input.path === "string" ? input.path : null;
      if (rawPath === null) { return tallyPrecondition({ status: "unknown", reason: "missing_path", path: null, tool: toolKey, sessionId, workspaceRevision: workspaceRecord.revision, evidence: null, exactMatch: null, }); }
      const pathKey = normalizeToolPath(rawPath, workspace);
      if (pathKey === null) { return tallyPrecondition({ status: "unknown", reason: "invalid_path", path: null, tool: toolKey, sessionId, workspaceRevision: workspaceRecord.revision, evidence: null, exactMatch: null, }); }
      const oldString = toolKey === "edit" && input ? input.oldString : undefined;
      return tallyPrecondition( evaluateSinglePrecondition( workspaceRecord, sessionId, pathKey, toolKey, oldString, expectedWorkspaceRevision, ), ); }
    const patchText = input && typeof input.patchText === "string" ? input.patchText : null;
    const rawPaths = extractPatchPaths(patchText);
    if (rawPaths === null) { return tallyPrecondition({ status: "unknown", reason: "patch_paths_unavailable", path: null, tool: toolKey, sessionId, workspaceRevision: workspaceRecord.revision, evidence: null, exactMatch: null, }); }
    let firstUnknown = null;
    const evidence = [];
    for (const rawPath of rawPaths) { const pathKey = normalizeToolPath(rawPath, workspace);
      if (pathKey === null) { if (firstUnknown === null) firstUnknown = { status: "unknown", reason: "invalid_path", path: rawPath };
        continue; }
      const result = evaluateSinglePrecondition( workspaceRecord, sessionId, pathKey, "patch", undefined, expectedWorkspaceRevision, );
      if (result.status === "stale") return tallyPrecondition(result);
      if (result.status === "unknown") { if (firstUnknown === null) firstUnknown = result; } else { evidence.push(result.evidence); } }
    if (firstUnknown !== null) return tallyPrecondition(firstUnknown);
    return tallyPrecondition({ status: "fresh", reason: "evidence_current", path: rawPaths[0] ?? null, tool: toolKey, sessionId, workspaceRevision: workspaceRecord.revision, evidence: evidence[0] ?? null, exactMatch: null, }); }
  function recordRead(workspaceRecord, session, base, event) { const result = isPlainObject(event.result) ? event.result : null;
    const output = result && isPlainObject(result.output) ? result.output : null;
    const rawPath = base.input && typeof base.input.path === "string" ? base.input.path : null;
    const pathKey = rawPath === null ? null : normalizeToolPath(rawPath, workspace);
    if ( output === null || output.type !== "text" || !Number.isSafeInteger(output.offset) || output.offset < 1 || typeof output.content !== "string" || (output.next !== undefined &&
        (!Number.isSafeInteger(output.next) || output.next <= output.offset)) ) { if (pathKey !== null) markPathUnknown(session, pathKey, "read_result_unavailable");
      markUnavailable("invalid_read_output");
      return; }
    if (pathKey === null) { markUnavailable(rawPath === null ? "missing_read_path" : "invalid_path");
      return; }
    const content = output.content;
    const bytes = byteLength(content);
    const hash = sha256(content);
    const complete = output.offset === 1 && output.next === undefined && !(isPlainObject(result.metadata) && result.metadata.truncated === true);
    const startLine = output.offset;
    const lines = lineParts(content);
    const endLine = lines.length === 0 ? startLine - 1 : startLine + lines.length - 1;
    const nextLine = output.next === undefined ? null : output.next;
    let divergence = false;
    for (const sibling of workspaceRecord.sessions.values()) { const existing = sibling.entries.get(pathKey);
      if (!existing) continue;
      if (existing.workspaceRevision !== workspaceRecord.revision) continue;
      if (existing.state !== "fresh" && existing.state !== "partial") continue;
      const relation = existingReadRelation(existing, complete, startLine, content, hash);
      if (relation === "different") { divergence = true;
        break; } }
    if (divergence) invalidateWorkspace(workspaceRecord, "stale", "content_divergence", "read");
    const currentRevision = workspaceRecord.revision;
    const existingSame = session.entries.get(pathKey) || null;
    if ( complete && existingSame && existingSame.state === "fresh" && existingSame.complete && existingSame.workspaceRevision === currentRevision && existingSame.sha256 === hash && existingSame.text !== null ) { session.readOrdinal += 1;
      existingSame.readOrdinal = session.readOrdinal;
      existingSame.lastUsedSeq = ++sequence;
      existingSame.startLine = 1;
      existingSame.endLine = endLine;
      existingSame.nextLine = null;
      counters.readResultsRecorded += 1;
      counters.freshReadsRecorded += 1;
      return; }
    if (!complete && existingSame && existingSame.state === "fresh" && existingSame.complete) { if ( existingSame.workspaceRevision === currentRevision && existingSame.text !== null && pageMatchesFull(existingSame.text, startLine, content)
      ) { session.readOrdinal += 1;
        existingSame.readOrdinal = session.readOrdinal;
        existingSame.lastUsedSeq = ++sequence;
        counters.readResultsRecorded += 1;
        counters.partialReadsRecorded += 1;
        return; } }
    if (existingSame) dropEntryText(session, existingSame);
    ensureEntryCapacity(session, pathKey);
    session.readOrdinal += 1;
    const entry = { path: pathKey, state: complete ? "fresh" : "partial", complete, reason: complete ? "evidence_current" : "partial_read", workspaceRevision: currentRevision, bytes, sha256: hash, startLine, endLine, nextLine,
      readOrdinal: session.readOrdinal, lastUsedSeq: ++sequence, text: null, textBytes: 0, staleAtRevision: null, unknownAtRevision: null, staleTool: null, };
    if (bytes <= FRESHNESS_LIMITS.maxFileBytes && setEntryText(session, entry, content)) {
      // Text retained in bounded memory only.
    } else { if (bytes <= FRESHNESS_LIMITS.maxFileBytes) counters.byteBudgetFallbacks += 1;
      entry.state = "unknown";
      entry.complete = false;
      entry.reason = bytes > FRESHNESS_LIMITS.maxFileBytes ? "content_over_limit" : "memory_budget";
      entry.unknownAtRevision = currentRevision; }
    session.entries.set(pathKey, entry);
    counters.readResultsRecorded += 1;
    if (complete && entry.state === "fresh") counters.freshReadsRecorded += 1;
    else if (!complete) counters.partialReadsRecorded += 1;
    else counters.unusableReadsRecorded += 1; }
  function onPrompt(event) { try { counters.promptEvents += 1;
      if (!workspace) { markUnavailable("missing_workspace");
        return undefined; }
      if (!isPlainObject(event) || !validString(event.sessionID, 256)) { markUnavailable("missing_session");
        return undefined; }
      const workspaceRecord = getWorkspaceRecord();
      const session = workspaceRecord.sessions.get(event.sessionID);
      if (session) { touchSession(workspaceRecord, session);
        if (session.pending.size > 0) { counters.pendingCleared += session.pending.size;
          session.pending.clear(); } } } catch { counters.internalErrors += 1;
      markUnavailable("prompt_internal_error"); }
    return undefined; }
  function onToolBefore(event) { try { counters.toolBeforeEvents += 1;
      if (!workspace) { markUnavailable("missing_workspace");
        return undefined; }
      const base = eventIdentity(event);
      if (!base.ok) { markUnavailable(base.reason);
        return undefined; }
      const workspaceRecord = getWorkspaceRecord();
      const session = getSessionRecord(workspaceRecord, base.sessionId);
      const classification = classifyTool(base.toolKey);
      const existingState = session.calls.get(base.callId);
      if (existingState !== undefined) { counters.replayedBefore += 1;
        counters.replayedObservations += 1;
        if (classification.kind !== "read" && classification.kind !== "readonly") { counters.wouldBlockObservations += 1;
          if (enforcementActive) { counters.blockedCalls += 1;
            throw new FreshnessPreconditionError( "replayed_tool_call", `Freshness precondition blocked replayed tool call ${base.callId} for ${base.toolKey}.`, { tool: base.toolKey }, ); } }
        return undefined; }
      rememberCallState(session, base.callId, "before");
      rememberPending(session, base.callId, base.toolKey, classification.kind);
      if (PRECONDITION_TOOLS.has(base.toolKey)) { const precondition = evaluateMutationPrecondition( workspaceRecord, base.sessionId, base.toolKey, base.input, );
        if (precondition.status === "stale") { counters.wouldBlockObservations += 1;
          if (enforcementActive) { rememberCallState(session, base.callId, "blocked");
            session.pending.delete(base.callId);
            counters.blockedCalls += 1;
            throw new FreshnessPreconditionError( "evidence_stale", `Freshness precondition blocked stale ${base.toolKey} for ${precondition.path || "the requested path"}; re-read the file before retrying.`,
              { path: precondition.path, tool: base.toolKey }, ); } } }
      return undefined; } catch (error) { if (error instanceof FreshnessPreconditionError) throw error;
      counters.internalErrors += 1;
      markUnavailable("before_internal_error");
      return undefined; } }
  function onToolAfter(event) { try { counters.toolAfterEvents += 1;
      if (!workspace) { markUnavailable("missing_workspace");
        return undefined; }
      const base = eventIdentity(event);
      if (!base.ok) { markUnavailable(base.reason);
        return undefined; }
      const workspaceRecord = getWorkspaceRecord();
      const session = getSessionRecord(workspaceRecord, base.sessionId);
      const priorState = session.calls.get(base.callId);
      if (priorState === "completed" || priorState === "blocked") { if (priorState === "blocked") counters.ignoredAfterBlocked += 1;
        else { counters.replayedAfter += 1;
          counters.replayedObservations += 1; }
        return undefined; }
      rememberCallState(session, base.callId, "completed");
      if (session.pending.has(base.callId)) session.pending.delete(base.callId);
      else counters.unpairedAfter += 1;
      const status = event.status;
      if (status !== "completed" && status !== "error") { markUnavailable("invalid_tool_status");
        return undefined; }
      const classification = classifyTool(base.toolKey);
      if (classification.kind === "read") { if (status === "completed") recordRead(workspaceRecord, session, base, event);
        return undefined; }
      if (classification.kind === "readonly") return undefined;
      if (status === "completed") { if (classification.kind === "known_mutation") { invalidateWorkspace(workspaceRecord, "stale", "mutation_observed", base.toolKey);
          counters.mutationsObserved += 1; } else { invalidateWorkspace(workspaceRecord, "unknown", "unverified_tool_mutation", base.toolKey);
          counters.unknownMutationsObserved += 1; } } else {
        // A failed mutation/unknown tool can leave partial writes (patch is not
        // transactional), so its exact file effect is unverified.
        invalidateWorkspace(workspaceRecord, "unknown", "mutating_tool_error_uncertain", base.toolKey);
        counters.unknownMutationsObserved += 1; }
      return undefined; } catch { counters.internalErrors += 1;
      markUnavailable("after_internal_error");
      return undefined; } }
  function publicPrecondition(result) { return freezeDeep({ ...result, wouldBlock: enforcementActive && result.status === "stale", }); }
  function checkPrecondition(input) { try { if (!workspace) { markUnavailable("missing_workspace");
        return publicPrecondition({ status: "unknown", reason: "missing_workspace", path: null, tool: null, sessionId: null, workspaceRevision: null, evidence: null, exactMatch: null, }); }
      if (!isPlainObject(input)) { return publicPrecondition( tallyPrecondition({ status: "unknown", reason: "invalid_precondition_input", path: null, tool: null, sessionId: null, workspaceRevision: null, evidence: null, exactMatch: null,
          }), ); }
      const allowed = new Set([ "sessionId", "path", "tool", "oldString", "expectedWorkspaceRevision", ]);
      if (Object.keys(input).some((key) => !allowed.has(key))) { return publicPrecondition( tallyPrecondition({ status: "unknown", reason: "invalid_precondition_input", path: null, tool: null, sessionId: null, workspaceRevision: null,
            evidence: null, exactMatch: null, }), ); }
      if (!validString(input.sessionId, 256)) { markUnavailable("missing_session");
        return publicPrecondition( tallyPrecondition({ status: "unknown", reason: "missing_session", path: null, tool: null, sessionId: null, workspaceRevision: null, evidence: null, exactMatch: null, }), ); }
      if (!validString(input.path, FRESHNESS_LIMITS.maxPathBytes)) { return publicPrecondition( tallyPrecondition({ status: "unknown", reason: "missing_path", path: null,
            tool: typeof input.tool === "string" ? input.tool.toLowerCase() : null, sessionId: input.sessionId, workspaceRevision: null, evidence: null, exactMatch: null, }), ); }
      const toolKey = typeof input.tool === "string" ? input.tool.toLowerCase() : "edit";
      if (!validString(toolKey, 128) || !PRECONDITION_TOOLS.has(toolKey)) { return publicPrecondition( tallyPrecondition({ status: "unknown", reason: "unsupported_precondition_tool", path: null, tool: toolKey, sessionId: input.sessionId,
            workspaceRevision: null, evidence: null, exactMatch: null, }), ); }
      const workspaceRecord = getWorkspaceRecord();
      const pathKey = normalizeToolPath(input.path, workspace);
      if (pathKey === null) { return publicPrecondition( tallyPrecondition({ status: "unknown", reason: "invalid_path", path: null, tool: toolKey, sessionId: input.sessionId, workspaceRevision: workspaceRecord.revision, evidence: null,
            exactMatch: null, }), ); }
      if (toolKey === "patch") { return publicPrecondition( evaluateMutationPrecondition( workspaceRecord, input.sessionId, toolKey, { patchText: input.oldString }, input.expectedWorkspaceRevision, ), ); }
      return publicPrecondition( tallyPrecondition( evaluateSinglePrecondition( workspaceRecord, input.sessionId, pathKey, toolKey, input.oldString, input.expectedWorkspaceRevision, ), ), ); } catch { counters.internalErrors += 1;
      markUnavailable("precondition_internal_error");
      return publicPrecondition({ status: "unknown", reason: "precondition_internal_error", path: null, tool: null, sessionId: null, workspaceRevision: null, evidence: null, exactMatch: null, }); } }
  function capabilities() { return freezeDeep({ schema: FRESHNESS_SCHEMA, mode: enforcementActive ? "authoritative_gated" : "observation_only", observationActive: workspace !== null, workspaceIdentityBound: workspace !== null,
      workspaceScoped: true, sessionScoped: true, readEvidenceTracking: true, partialReadTracking: true, revisionInvalidation: true, replayObservation: true, exactPreconditionEvaluation: true, authoritativePreWriteCheck: enforcementActive,
      preWriteEnforcement: enforcementActive, preWriteGate: "ctx.freshness.authoritativePreWrite === true or ctx[AUTHORITATIVE_PRE_WRITE] === true", replayBlocking: enforcementActive, exactPreconditionBlocking: enforcementActive,
      filesystemReads: false, rawDataPersistence: false, rawReadTextMemoryOnly: true, permissionHookRegistered: false, contextMutation: false, extraModelCalls: false, silentWrites: false, rollback: false, fullReasoningPreserved: true,
      shellOrUnknownMutationRevisionsProven: false, externalUnobservedChanges: "unknown_not_detectable", limits: { ...FRESHNESS_LIMITS }, }); }
  function snapshot() { const workspacesOut = [];
    let sessionCount = 0;
    let entryCount = 0;
    let pendingCalls = 0;
    let callIds = 0;
    for (const workspaceRecord of workspaces.values()) { const sessionsOut = [];
      for (const session of workspaceRecord.sessions.values()) { sessionCount += 1;
        pendingCalls += session.pending.size;
        callIds += session.calls.size;
        const entries = [...session.entries.values()] .map((entry) => { entryCount += 1;
            return { path: entry.path, state: entry.state, complete: entry.complete === true, reason: entry.reason ?? null, workspaceRevision: entry.workspaceRevision, bytes: entry.bytes, sha256: entry.sha256, startLine: entry.startLine,
              endLine: entry.endLine, nextLine: entry.nextLine, readOrdinal: entry.readOrdinal, staleAtRevision: entry.staleAtRevision ?? null, unknownAtRevision: entry.unknownAtRevision ?? null, staleTool: entry.staleTool ?? null,
              hasText: entry.text !== null && entry.text !== undefined, }; }) .sort((a, b) => a.path.localeCompare(b.path));
        sessionsOut.push({ sessionId: session.sessionId, textBytes: session.textBytes, pendingCalls: session.pending.size, callIds: session.calls.size, entries, }); }
      sessionsOut.sort((a, b) => a.sessionId.localeCompare(b.sessionId));
      workspacesOut.push({ workspaceKey: workspaceRecord.key, revision: workspaceRecord.revision, sessions: sessionsOut, }); }
    return freezeDeep({ schema: FRESHNESS_SCHEMA, capabilities: capabilities(), counters: { ...counters }, unavailableReasons: Object.fromEntries( Object.keys(unavailableReasons) .sort() .map((key) => [key, unavailableReasons[key]]), ),
      memory: { sessions: sessionCount, entries: entryCount, totalTextBytes, pendingCalls, callIds, limits: { ...FRESHNESS_LIMITS }, }, workspaces: workspacesOut, }); }
  const hooks = { session: Object.freeze({ prompt: onPrompt }), tool: Object.freeze({ "execute.before": onToolBefore, "execute.after": onToolAfter, }), };
  return Object.freeze({ schema: FRESHNESS_SCHEMA, workspaceBound: workspace !== null, workspace, hooks, onPrompt, onToolBefore, onToolAfter, checkPrecondition, capabilities, snapshot, }); }
export function createFreshnessHooks(ctx) { const controller = createFreshnessController(ctx);
  const hooks = { session: { prompt: controller.onPrompt, }, tool: { "execute.before": controller.onToolBefore, "execute.after": controller.onToolAfter, }, };
  // Non-enumerable diagnostics keep the enumerable shape a plain supported-hook
  // map for optional/entry.js composition.
  Object.defineProperties(hooks, { snapshot: { value: controller.snapshot, enumerable: false }, inspect: { value: controller.snapshot, enumerable: false }, capabilities: { value: controller.capabilities, enumerable: false },
    checkPrecondition: { value: controller.checkPrecondition, enumerable: false }, controller: { value: controller, enumerable: false }, });
  return hooks; }
export default createFreshnessHooks;
