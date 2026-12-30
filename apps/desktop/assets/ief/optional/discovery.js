// Athelia optional IEF advisory repository discovery (observation-only, no I/O).
//
// Dependency-free ES module. It observes already-authorized host tool results:
// only a completed, unmasked built-in `read` with structured complete text output
// contributes relative module edges. Raw source is parsed locally and discarded;
// no source text, snippets, digests of source, or host absolute paths are kept.
// It performs no filesystem/workspace scan, requests no reads, makes no model or
// prompt calls, alters no permissions or ranking, invents no resolutions, and
// never executes code. Every hint is advisory and bounded to the current session
// and workspace.
//
// Hook contract verified against OpenCode plugin source:
// - upstream/opencode/packages/plugin/src/effect/tool.ts ToolHooks.execute.after
// - upstream/opencode/packages/plugin/src/promise/tool.ts ToolHooks.execute.after
// - upstream/opencode/packages/core/src/tool.ts complete()/afterEvent result shape
// - upstream/opencode/packages/core/src/tool/plugin/read.ts read Input/Output
// - OpenCode 2.6.6 source audit: `execute.after` carries tool/input/status/result and
//   may observe the final tool name/input; stock sidecar is 2.6.6 while checkout is 2.4.6.
export const DISCOVERY_SCHEMA = "athelia.ief.optional.discovery.v1";
export const DISCOVERY_SUPPORTED_HOOKS = Object.freeze(["execute.after"]);
export const DISCOVERY_LIMITS = Object.freeze({ maxSessions: 16, maxFilesPerSession: 64, maxEdgesPerFile: 32, maxDynamicEdgesPerFile: 16, maxEdgesPerSession: 512, maxCallIdsPerSession: 256, maxFileBytes: 65536, maxPathBytes: 1024,
  maxSpecifierBytes: 512, maxWorkspaceBytes: 4096, maxTokensPerFile: 16000, maxQueryDepth: 3, maxQueryResults: 32, maxUnavailableReasons: 32, });
export const FILE_STATE = Object.freeze({ PARSED: "parsed", STALE: "stale", UNKNOWN: "unknown", UNSUPPORTED: "unsupported", });
const TOOL_KIND = Object.freeze({ READ: "read", READ_ONLY: "read_only", KNOWN_MUTATION: "known_mutation", UNKNOWN_MUTATION: "unknown_mutation", });
const READ_ONLY_TOOLS = new Set([ "read", "grep", "glob", "list", "ls", "skill", "question", "todowrite", "webfetch", "websearch", "web_fetch", "web_search", "classify", ]);
const KNOWN_MUTATIONS = new Set([ "edit", "write", "patch", "multiedit", "apply_patch", "notebook_edit", ]);
const MODULE_EXTENSIONS = new Set([".js", ".mjs", ".cjs", ".jsx", ".ts", ".tsx", ".mts", ".cts"]);
const SAFE_REASON = /^[a-z0-9_]{1,64}$/;
function isPlainObject(value) { if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null; }
function hasOwn(object, key) { return Object.prototype.hasOwnProperty.call(object, key); }
function validString(value, max) { return typeof value === "string" && value.length > 0 && value.length <= max && !value.includes("\u0000"); }
function utf8Length(text) { let bytes = 0;
  for (let i = 0; i < text.length; i += 1) { const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) { const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) { bytes += 4; i += 1; }
      else bytes += 3; } else bytes += 3; }
  return bytes; }
function hashKey(text) { let a = 0x811c9dc5, b = 0x9e3779b9;
  for (let i = 0; i < text.length; i += 1) { const code = text.charCodeAt(i);
    a = Math.imul(a ^ code, 16777619) >>> 0;
    b = Math.imul(b ^ (code + 0x9e), 2246822519) >>> 0; }
  return `${a.toString(16).padStart(8, "0")}${b.toString(16).padStart(8, "0")}`; }
function freezeDeep(value) { if (value === null || typeof value !== "object") return value;
  if (!Object.isFrozen(value)) Object.freeze(value);
  for (const key of Object.keys(value)) freezeDeep(value[key]);
  return value; }
function collapsePath(raw, lower) { let rest = raw, prefix = "";
  if (/^[A-Za-z]:\//.test(rest)) { prefix = rest.slice(0, 3); rest = rest.slice(3); }
  else if (rest.startsWith("/")) { prefix = "/"; rest = rest.slice(1); }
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
  if (location === null || typeof location !== "object") return null;
  const directoryRaw = typeof location.directory === "string" ? location.directory : location.project && typeof location.project.directory === "string" ? location.project.directory : null;
  const workspaceID = typeof location.workspaceID === "string" && location.workspaceID.length > 0 ? location.workspaceID : null;
  const projectID = location.project && typeof location.project.id === "string" && location.project.id.length > 0 ? location.project.id : null;
  if (!workspaceID && !projectID && directoryRaw === null) return null;
  if (directoryRaw !== null && (directoryRaw.length === 0 || directoryRaw.length > DISCOVERY_LIMITS.maxWorkspaceBytes || directoryRaw.includes("\u0000"))) return null;
  const slashDirectory = directoryRaw === null ? null : directoryRaw.replaceAll("\\", "/");
  const win = slashDirectory !== null && (/^[A-Za-z]:\//.test(slashDirectory) || directoryRaw.includes("\\"));
  const directory = slashDirectory === null ? null : collapsePath(slashDirectory, win);
  return { key: hashKey(JSON.stringify([directory, workspaceID, projectID])), directory, win }; }
function normalizeToolPath(raw, workspace) { if (typeof raw !== "string" || raw.length === 0 || raw.length > DISCOVERY_LIMITS.maxPathBytes || raw.includes("\u0000") || raw.includes("\r") || raw.includes("\n")) return null;
  const slashed = raw.replaceAll("\\", "/");
  const win = workspace.win || /^[A-Za-z]:\//.test(slashed) || raw.includes("\\");
  const collapsed = collapsePath(slashed, win);
  const absolute = /^[A-Za-z]:\//.test(slashed) || slashed.startsWith("/");
  if (absolute) { if (workspace.directory) { const boundary = workspace.directory.endsWith("/") ? workspace.directory : `${workspace.directory}/`;
      if (collapsed === workspace.directory) return null;
      if (collapsed.startsWith(boundary)) return collapsed.slice(boundary.length) || null; }
    return `@abs:${collapsed}`; }
  return collapsed === "." ? null : collapsed; }
function isLocalPath(pathKey) { return typeof pathKey === "string" && pathKey.length > 0 && !pathKey.startsWith("../") && !pathKey.startsWith("@abs:") && !pathKey.startsWith("~") && pathKey !== "."; }
function extensionOf(pathKey) { const base = pathKey.slice(pathKey.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(dot).toLowerCase() : ""; }
function classifyTool(toolKey) { if (toolKey === "read") return TOOL_KIND.READ;
  if (READ_ONLY_TOOLS.has(toolKey)) return TOOL_KIND.READ_ONLY;
  if (KNOWN_MUTATIONS.has(toolKey)) return TOOL_KIND.KNOWN_MUTATION;
  return TOOL_KIND.UNKNOWN_MUTATION; }
// Lexical scanner for relative module edges. It skips comments, strings inside
// ordinary code, templates, and regex literals, then recognizes ESM import/export
// and literal require forms. It never evaluates source.
function tokenize(source) { const tokens = [];
  const maxTokens = DISCOVERY_LIMITS.maxTokensPerFile;
  const len = source.length;
  let i = 0;
  let parseIncomplete = false;
  const add = (type, value) => { if (tokens.length >= maxTokens) { parseIncomplete = true; return false; }
    tokens.push({ type, value });
    return true; };
  const skipLineComment = () => { while (i < len && source[i] !== "\n" && source[i] !== "\r") i += 1; };
  const skipBlockComment = () => { i += 2;
    while (i < len - 1 && !(source[i] === "*" && source[i + 1] === "/")) i += 1;
    if (i >= len - 1) { parseIncomplete = true; i = len; return; }
    i += 2; };
  const readString = (quote) => { i += 1;
    let out = "";
    while (i < len) { const ch = source[i++];
      if (ch === quote) return { ok: true, value: out };
      if (ch === "\n" || ch === "\r") { parseIncomplete = true; return { ok: false, value: "" }; }
      if (ch !== "\\") { out += ch; continue; }
      if (i >= len) { parseIncomplete = true; return { ok: false, value: "" }; }
      const esc = source[i++];
      if (esc === "n") out += "\n";
      else if (esc === "r") out += "\r";
      else if (esc === "t") out += "\t";
      else if (esc === "b") out += "\b";
      else if (esc === "f") out += "\f";
      else if (esc === "v") out += "\v";
      else if (esc === "0") out += "\0";
      else if (esc === "\n") continue;
      else if (esc === "\r") { if (source[i] === "\n") i += 1; continue; }
      else if (esc === "x" && /^[0-9a-fA-F]{2}$/.test(source.slice(i, i + 2))) { out += String.fromCharCode(parseInt(source.slice(i, i + 2), 16));
        i += 2; } else if (esc === "u" && /^[0-9a-fA-F]{4}$/.test(source.slice(i, i + 4))) { out += String.fromCharCode(parseInt(source.slice(i, i + 4), 16));
        i += 4; } else out += esc; }
    parseIncomplete = true;
    return { ok: false, value: "" }; };
  const skipTemplateLiteral = () => { i += 1;
    while (i < len) { const ch = source[i++];
      if (ch === "`") return true;
      if (ch === "\\") { if (i < len) i += 1; continue; }
      if (ch === "$" && source[i] === "{") { i += 1; skipTemplateExpression(); if (parseIncomplete) return false; } }
    parseIncomplete = true;
    return false; };
  const skipTemplateExpression = () => { let depth = 1;
    while (i < len && depth > 0) { const ch = source[i];
      if (ch === '"' || ch === "'") { readString(ch); continue; }
      if (ch === "`") { skipTemplateLiteral(); continue; }
      if (ch === "/" && source[i + 1] === "/") { skipLineComment(); continue; }
      if (ch === "/" && source[i + 1] === "*") { skipBlockComment(); continue; }
      if (ch === "{") { depth += 1; i += 1; continue; }
      if (ch === "}") { depth -= 1; i += 1; continue; }
      i += 1; }
    if (depth > 0) parseIncomplete = true; };
  const regexAllowed = (prev) => { if (!prev) return true;
    if (prev.type === "punct") return "([{,;:=!?&|+-*%<>~^".includes(prev.value);
    if (prev.type === "id") return new Set(["return", "case", "throw", "else", "do", "typeof", "void", "delete", "in", "of", "new", "yield", "await", "instanceof"]).has(prev.value);
    return false; };
  const skipRegex = () => { i += 1;
    let inClass = false;
    while (i < len) { const ch = source[i++];
      if (ch === "\\") { if (i < len) i += 1; continue; }
      if (ch === "[") inClass = true;
      else if (ch === "]") inClass = false;
      else if (ch === "/" && !inClass) { while (i < len && /[A-Za-z]/.test(source[i])) i += 1; return true; }
      else if (ch === "\n" || ch === "\r") { parseIncomplete = true; return false; } }
    parseIncomplete = true;
    return false; };
  const isIdStart = (ch) => /[A-Za-z_$]/.test(ch) || ch.charCodeAt(0) >= 0x80;
  const isIdPart = (ch) => /[A-Za-z0-9_$]/.test(ch) || ch.charCodeAt(0) >= 0x80;
  while (i < len) { const ch = source[i];
    if (ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === "\f" || ch === "\v") { i += 1; continue; }
    if (ch === "/" && source[i + 1] === "/") { skipLineComment(); continue; }
    if (ch === "/" && source[i + 1] === "*") { skipBlockComment(); continue; }
    if (ch === '"' || ch === "'") { const result = readString(ch);
      if (result.ok && !add("string", result.value)) break;
      continue; }
    if (ch === "`") { if (!add("template", "")) break;
      skipTemplateLiteral();
      continue; }
    if (ch === "/" && regexAllowed(tokens[tokens.length - 1])) { skipRegex();
      if (!add("regex", "")) break;
      continue; }
    if (isIdStart(ch)) { const start = i;
      i += 1;
      while (i < len && isIdPart(source[i])) i += 1;
      if (!add("id", source.slice(start, i))) break;
      continue; }
    if (ch >= "0" && ch <= "9") { i += 1;
      while (i < len && /[0-9A-Za-z_.]/.test(source[i])) i += 1;
      if (!add("number", "0")) break;
      continue; }
    if (!add("punct", ch)) break;
    i += 1; }
  return { tokens, parseIncomplete }; }
function classifySpecifier(specifier, fromPath) { if (typeof specifier !== "string" || specifier.length === 0 || specifier.length > DISCOVERY_LIMITS.maxSpecifierBytes || specifier.includes("\u0000")) return { kind: "unknown" };
  if (!(specifier.startsWith("./") || specifier.startsWith("../"))) return { kind: "nonlocal" };
  if (specifier.includes("?") || specifier.includes("#") || specifier.includes("\\")) return { kind: "unknown" };
  const parts = fromPath.split("/").slice(0, -1);
  for (const segment of specifier.split("/")) { if (segment === "" || segment === ".") continue;
    if (segment === "..") { if (parts.length === 0) return { kind: "out_of_workspace" };
      parts.pop(); } else parts.push(segment); }
  if (parts.length === 0) return { kind: "unknown" };
  const target = parts.join("/");
  if (target.length > DISCOVERY_LIMITS.maxPathBytes || target.startsWith("..")) return { kind: "out_of_workspace" };
  return { kind: "local", target }; }
function extractModuleData(parsed, fromPath) { const { tokens } = parsed;
  const edges = [];
  const dynamicEdges = [];
  const edgeKeys = new Set();
  let parseIncomplete = parsed.parseIncomplete;
  let unknownSyntax = 0, dynamicUnknown = 0, nonLocal = 0, outOfWorkspace = 0;
  let edgeLimit = false, dynamicLimit = false;
  const addSpecifier = (specifier, kind, options = {}) => { const resolved = classifySpecifier(specifier, fromPath);
    if (resolved.kind === "nonlocal") { nonLocal += 1; return; }
    if (resolved.kind === "out_of_workspace") { outOfWorkspace += 1; parseIncomplete = true; return; }
    if (resolved.kind === "unknown") { unknownSyntax += 1; parseIncomplete = true; return; }
    if (kind === "dynamic") { if (dynamicEdges.length >= DISCOVERY_LIMITS.maxDynamicEdgesPerFile) { dynamicLimit = true; parseIncomplete = true; return; }
      dynamicEdges.push({ target: resolved.target });
      return; }
    const key = `${kind}:${options.reexportStar ? "1" : "0"}:${resolved.target}`;
    if (edgeKeys.has(key)) return;
    if (edges.length >= DISCOVERY_LIMITS.maxEdgesPerFile) { edgeLimit = true; parseIncomplete = true; return; }
    edgeKeys.add(key);
    const edge = { target: resolved.target, kind };
    if (kind === "reexport") { edge.reexport = true;
      if (options.reexportStar) { edge.reexportStar = true; edge.ambiguous = true; } }
    if (kind === "require") edge.syntax = "require";
    edges.push(edge); };
  for (let index = 0; index < tokens.length; index += 1) { const token = tokens[index];
    if (token.type !== "id") continue;
    const prev = tokens[index - 1];
    const next = tokens[index + 1];
    if (prev && prev.type === "punct" && prev.value === ".") continue;
    if (next && next.type === "punct" && next.value === ":") continue;
    if (token.value === "import") { if (!next) { unknownSyntax += 1; continue; }
      if (next.type === "punct" && next.value === ".") continue;
      if (next.type === "punct" && next.value === "(") { const arg = tokens[index + 2];
        if (arg && arg.type === "string") addSpecifier(arg.value, "dynamic");
        else if (arg && arg.type === "punct" && arg.value === ")") continue;
        else { dynamicUnknown += 1; parseIncomplete = true; }
        continue; }
      if (next.type === "string") { addSpecifier(next.value, "static"); continue; }
      let j = index + 1, braces = 0, found = -1;
      for (; j < tokens.length && j < index + 256; j += 1) { const current = tokens[j];
        if (current.type === "punct") { if (current.value === "{") braces += 1;
          else if (current.value === "}") braces = Math.max(0, braces - 1);
          else if (current.value === ";" && braces === 0) break; }
        if (braces === 0 && current.type === "id" && current.value === "from") { found = j; break; }
        if (j > index + 1 && current.type === "id" && current.value === "import" && braces === 0) break; }
      if (found >= 0) { const specifier = tokens[found + 1];
        if (specifier && specifier.type === "string") addSpecifier(specifier.value, "static");
        else { unknownSyntax += 1; parseIncomplete = true; }
        index = found; } else { unknownSyntax += 1; parseIncomplete = true; }
      continue; }
    if (token.value === "export") { if (!next) continue;
      let j = index + 1;
      let star = false;
      if (tokens[j]?.type === "id" && tokens[j].value === "type") j += 1;
      if (tokens[j]?.type === "punct" && tokens[j].value === "*") { star = true; j += 1; }
      else if (tokens[j]?.type === "punct" && tokens[j].value === "{") { let depth = 0, closed = false;
        for (; j < tokens.length; j += 1) { const current = tokens[j];
          if (current.type === "punct" && current.value === "{") depth += 1;
          else if (current.type === "punct" && current.value === "}") { depth -= 1;
            if (depth === 0) { j += 1; closed = true; break; } } }
        if (!closed) { unknownSyntax += 1; parseIncomplete = true; continue; } } else continue;
      if (star && tokens[j]?.type === "id" && tokens[j].value === "as") j += 2;
      if (tokens[j]?.type === "id" && tokens[j].value === "from") { const specifier = tokens[j + 1];
        if (specifier && specifier.type === "string") addSpecifier(specifier.value, "reexport", { reexportStar: star });
        else { unknownSyntax += 1; parseIncomplete = true; }
        index = j + 1; } else if (star) { unknownSyntax += 1; parseIncomplete = true; }
      continue; }
    if (token.value === "require" && !(prev && prev.type === "id" && prev.value === "function") && next && next.type === "punct" && next.value === "(") { const arg = tokens[index + 2];
      const close = tokens[index + 3];
      if (arg && arg.type === "string" && close && close.type === "punct" && close.value === ")") addSpecifier(arg.value, "require");
      else { dynamicUnknown += 1; parseIncomplete = true; } } }
  const reExportAmbiguous = edges.some((edge) => edge.reexportStar === true);
  const dynamic = dynamicEdges.length > 0 || dynamicUnknown > 0;
  const unknown = unknownSyntax > 0 || dynamicUnknown > 0 || parseIncomplete || outOfWorkspace > 0;
  const incomplete = parseIncomplete || unknown || dynamic || reExportAmbiguous || edgeLimit || dynamicLimit;
  return { edges, dynamicEdges, parseIncomplete, flags: { dynamic, unknown, reExportAmbiguous, incomplete, unknownImports: unknownSyntax + dynamicUnknown, nonLocalImports: nonLocal, outOfWorkspaceImports: outOfWorkspace, dynamicUnknown,
      truncated: edgeLimit || dynamicLimit, }, }; }
function initialCounters() { return { toolAfterEvents: 0, readEventsObserved: 0, completeReadsParsed: 0, completeReadsUnsupported: 0, partialReadsIgnored: 0, malformedReadsIgnored: 0, nonLocalReadsIgnored: 0, duplicateAfterIgnored: 0,
    readOnlyToolsObserved: 0, mutationsObserved: 0, unknownMutationsObserved: 0, mutationErrorsObserved: 0, revisionIncrements: 0, staleTransitions: 0, unknownTransitions: 0, alreadyStaleObservations: 0, alreadyUnknownObservations: 0,
    filesParsed: 0, filesReplaced: 0, edgeRevisions: 0, parseIncompleteFiles: 0, staticEdgesObserved: 0, reexportEdgesObserved: 0, dynamicEdgesObserved: 0, unknownImportsObserved: 0, nonLocalImportsObserved: 0,
    outOfWorkspaceImportsObserved: 0, evictedSessions: 0, evictedFiles: 0, queries: 0, queryNotFound: 0, queryStale: 0, queryUnknown: 0, queryTruncated: 0, unavailableSignals: 0, internalErrors: 0, }; }
export function createDiscoveryController(ctx) { const workspace = resolveWorkspace(ctx);
  const workspaces = new Map();
  const counters = initialCounters();
  const unavailableReasons = Object.create(null);
  let sequence = 0;
  const markUnavailable = (reason) => { counters.unavailableSignals += 1;
    const key = typeof reason === "string" && SAFE_REASON.test(reason) ? reason : "unknown";
    if (hasOwn(unavailableReasons, key)) unavailableReasons[key] += 1;
    else if (Object.keys(unavailableReasons).length < DISCOVERY_LIMITS.maxUnavailableReasons) unavailableReasons[key] = 1;
    else unavailableReasons.other = (unavailableReasons.other || 0) + 1; };
  const getWorkspaceRecord = () => { if (!workspace) return null;
    let record = workspaces.get(workspace.key);
    if (!record) { record = { key: workspace.key, revision: 1, sessions: new Map(), lastUsedSeq: 0 };
      workspaces.set(workspace.key, record); }
    return record; };
  const totalSessions = () => { let total = 0;
    for (const record of workspaces.values()) total += record.sessions.size;
    return total; };
  const evictSession = (record, session) => { for (const node of session.files.values()) { session.edgeCount -= (node.edges?.length || 0) + (node.dynamicEdges?.length || 0); }
    record.sessions.delete(session.sessionId);
    counters.evictedSessions += 1; };
  const evictOldestSession = () => { let chosen = null;
    for (const record of workspaces.values()) { for (const session of record.sessions.values()) { if (!chosen || session.lastUsedSeq < chosen.session.lastUsedSeq) chosen = { record, session }; } }
    if (chosen) evictSession(chosen.record, chosen.session); };
  const touchSession = (record, session) => { sequence += 1;
    session.lastUsedSeq = sequence;
    record.lastUsedSeq = sequence; };
  const getSession = (record, sessionId) => { let session = record.sessions.get(sessionId);
    if (session) { touchSession(record, session); return session; }
    while (totalSessions() >= DISCOVERY_LIMITS.maxSessions) evictOldestSession();
    session = { sessionId, files: new Map(), calls: new Map(), edgeCount: 0, readOrdinal: 0, lastUsedSeq: 0 };
    record.sessions.set(sessionId, session);
    touchSession(record, session);
    return session; };
  const rememberCall = (session, callId) => { if (session.calls.has(callId)) return false;
    session.calls.set(callId, true);
    while (session.calls.size > DISCOVERY_LIMITS.maxCallIdsPerSession) { const oldest = session.calls.keys().next().value;
      if (oldest === undefined) break;
      session.calls.delete(oldest); }
    return true; };
  const evictFile = (session, pathKey) => { const node = session.files.get(pathKey);
    if (!node) return false;
    session.edgeCount -= (node.edges?.length || 0) + (node.dynamicEdges?.length || 0);
    if (session.edgeCount < 0) session.edgeCount = 0;
    session.files.delete(pathKey);
    counters.evictedFiles += 1;
    return true; };
  const ensureCapacity = (session, pathKey, incomingEdges) => { while (!session.files.has(pathKey) && session.files.size >= DISCOVERY_LIMITS.maxFilesPerSession) { let oldest = null;
      for (const node of session.files.values()) { if (!oldest || node.lastUsedSeq < oldest.lastUsedSeq) oldest = node; }
      if (!oldest) break;
      evictFile(session, oldest.path); }
    while (session.edgeCount + incomingEdges > DISCOVERY_LIMITS.maxEdgesPerSession) { let oldest = null;
      for (const node of session.files.values()) { if (node.path === pathKey) continue;
        if (!oldest || node.lastUsedSeq < oldest.lastUsedSeq) oldest = node; }
      if (!oldest) break;
      evictFile(session, oldest.path); } };
  const transitionWorkspace = (record, targetState, reason, toolKey = null) => { const previousRevision = record.revision;
    record.revision += 1;
    counters.revisionIncrements += 1;
    for (const session of record.sessions.values()) { for (const node of session.files.values()) { if (node.state === FILE_STATE.STALE) { if (targetState === FILE_STATE.STALE) counters.alreadyStaleObservations += 1;
          continue; }
        if (node.state === FILE_STATE.UNKNOWN) { counters.alreadyUnknownObservations += 1;
          continue; }
        if (node.state !== FILE_STATE.PARSED && node.state !== FILE_STATE.UNSUPPORTED) continue;
        session.edgeCount -= (node.edges?.length || 0) + (node.dynamicEdges?.length || 0);
        if (session.edgeCount < 0) session.edgeCount = 0;
        node.edges = [];
        node.dynamicEdges = [];
        node.edgeCount = 0;
        node.dynamicEdgeCount = 0;
        node.state = targetState;
        node.reason = reason;
        node.staleAtRevision = targetState === FILE_STATE.STALE ? previousRevision : null;
        node.unknownAtRevision = targetState === FILE_STATE.UNKNOWN ? previousRevision : null;
        node.staleTool = toolKey;
        node.flags = { ...node.flags, incomplete: true };
        if (targetState === FILE_STATE.STALE) counters.staleTransitions += 1;
        else counters.unknownTransitions += 1; } } };
  const eventIdentity = (event) => { if (!isPlainObject(event)) return { ok: false, reason: "invalid_event" };
    if (!validString(event.sessionID, 256)) return { ok: false, reason: "missing_session" };
    if (!validString(event.id, 256)) return { ok: false, reason: "missing_call_id" };
    if (!validString(event.tool, 128)) return { ok: false, reason: "missing_tool" };
    return { ok: true, sessionId: event.sessionID, callId: event.id, toolKey: event.tool.toLowerCase(), input: isPlainObject(event.input) ? event.input : null, }; };
  const recordRead = (record, session, base, event) => { const result = isPlainObject(event.result) ? event.result : null;
    const output = result && isPlainObject(result.output) ? result.output : null;
    const rawPath = base.input && typeof base.input.path === "string" ? base.input.path : null;
    if (!output || output.type !== "text" || !Number.isSafeInteger(output.offset) || output.offset < 1 || typeof output.content !== "string" ||
        (output.next !== undefined && (!Number.isSafeInteger(output.next) || output.next <= output.offset))) { counters.malformedReadsIgnored += 1;
      markUnavailable("invalid_read_output");
      return; }
    const complete = output.offset === 1 && output.next === undefined && !(isPlainObject(result.metadata) && result.metadata.truncated === true);
    if (!complete) { counters.partialReadsIgnored += 1; return; }
    if (rawPath === null) { markUnavailable("missing_read_path"); counters.malformedReadsIgnored += 1; return; }
    const pathKey = normalizeToolPath(rawPath, workspace);
    if (pathKey === null) { markUnavailable("invalid_path"); counters.malformedReadsIgnored += 1; return; }
    if (!isLocalPath(pathKey)) { counters.nonLocalReadsIgnored += 1; markUnavailable("non_local_read_path"); return; }
    const content = output.content;
    const bytes = utf8Length(content);
    const extension = extensionOf(pathKey);
    const previous = session.files.get(pathKey) || null;
    let nextNode;
    if (!MODULE_EXTENSIONS.has(extension)) { nextNode = { path: pathKey, state: FILE_STATE.UNSUPPORTED, reason: "unsupported_file_type", extension, bytes,
        revision: record.revision, readOrdinal: 0, lastUsedSeq: 0, edges: [], dynamicEdges: [], edgeCount: 0, dynamicEdgeCount: 0, parseIncomplete: false,
        flags: { dynamic: false, unknown: false, reExportAmbiguous: false, incomplete: false, unknownImports: 0, nonLocalImports: 0, outOfWorkspaceImports: 0, truncated: false },
        staleAtRevision: null, unknownAtRevision: null, staleTool: null, };
      counters.completeReadsUnsupported += 1; } else if (bytes > DISCOVERY_LIMITS.maxFileBytes || content.includes("\u0000")) { nextNode = { path: pathKey, state: FILE_STATE.UNKNOWN, reason: "content_over_limit", extension, bytes,
        revision: record.revision, readOrdinal: 0, lastUsedSeq: 0, edges: [], dynamicEdges: [], edgeCount: 0, dynamicEdgeCount: 0, parseIncomplete: true,
        flags: { dynamic: false, unknown: true, reExportAmbiguous: false, incomplete: true, unknownImports: 0, nonLocalImports: 0, outOfWorkspaceImports: 0, truncated: false },
        staleAtRevision: null, unknownAtRevision: record.revision, staleTool: null, };
      counters.malformedReadsIgnored += 1; } else { const parsed = tokenize(content);
      const extracted = extractModuleData(parsed, pathKey);
      nextNode = { path: pathKey, state: FILE_STATE.PARSED, reason: "parsed", extension, bytes, revision: record.revision, readOrdinal: 0, lastUsedSeq: 0, edges: extracted.edges, dynamicEdges: extracted.dynamicEdges,
        edgeCount: extracted.edges.length, dynamicEdgeCount: extracted.dynamicEdges.length, parseIncomplete: extracted.parseIncomplete, flags: extracted.flags, staleAtRevision: null, unknownAtRevision: null, staleTool: null, }; }
    session.readOrdinal += 1;
    nextNode.readOrdinal = session.readOrdinal;
    nextNode.lastUsedSeq = ++sequence;
    if (previous) { session.edgeCount -= (previous.edges?.length || 0) + (previous.dynamicEdges?.length || 0);
      if (session.edgeCount < 0) session.edgeCount = 0;
      counters.filesReplaced += 1; }
    ensureCapacity(session, pathKey, nextNode.edgeCount + nextNode.dynamicEdgeCount);
    session.files.set(pathKey, nextNode);
    session.edgeCount += nextNode.edgeCount + nextNode.dynamicEdgeCount;
    if (nextNode.state === FILE_STATE.PARSED) { counters.completeReadsParsed += 1;
      counters.filesParsed += 1;
      if (nextNode.parseIncomplete || nextNode.flags.incomplete) counters.parseIncompleteFiles += 1;
      counters.staticEdgesObserved += extractedCount(nextNode, "static") + extractedCount(nextNode, "require");
      counters.reexportEdgesObserved += extractedCount(nextNode, "reexport");
      counters.dynamicEdgesObserved += nextNode.dynamicEdgeCount;
      counters.unknownImportsObserved += nextNode.flags.unknownImports;
      counters.nonLocalImportsObserved += nextNode.flags.nonLocalImports;
      counters.outOfWorkspaceImportsObserved += nextNode.flags.outOfWorkspaceImports;
      if (previous && previous.state === FILE_STATE.PARSED) { const before = JSON.stringify([previous.edges, previous.dynamicEdges]);
        const after = JSON.stringify([nextNode.edges, nextNode.dynamicEdges]);
        if (before !== after) counters.edgeRevisions += 1; } } };
  const extractedCount = (node, kind) => node.edges.filter((edge) => edge.kind === kind).length;
  const onToolAfter = (event) => { try { counters.toolAfterEvents += 1;
      if (!workspace) { markUnavailable("missing_workspace"); return undefined; }
      const base = eventIdentity(event);
      if (!base.ok) { markUnavailable(base.reason); return undefined; }
      const record = getWorkspaceRecord();
      const session = getSession(record, base.sessionId);
      if (!rememberCall(session, base.callId)) { counters.duplicateAfterIgnored += 1; return undefined; }
      const status = event.status;
      if (status !== "completed" && status !== "error") { markUnavailable("invalid_tool_status"); return undefined; }
      const kind = classifyTool(base.toolKey);
      if (kind === TOOL_KIND.READ) { counters.readEventsObserved += 1;
        if (status === "completed") recordRead(record, session, base, event);
        return undefined; }
      if (kind === TOOL_KIND.READ_ONLY) { counters.readOnlyToolsObserved += 1; return undefined; }
      const isKnown = kind === TOOL_KIND.KNOWN_MUTATION;
      if (status === "completed") { if (isKnown) { transitionWorkspace(record, FILE_STATE.STALE, "mutation_observed", base.toolKey);
          counters.mutationsObserved += 1; } else { transitionWorkspace(record, FILE_STATE.UNKNOWN, "unverified_tool_mutation", base.toolKey);
          counters.unknownMutationsObserved += 1; } } else { transitionWorkspace(record, FILE_STATE.UNKNOWN, "mutating_tool_error_uncertain", base.toolKey);
        counters.mutationErrorsObserved += 1;
        if (isKnown) counters.mutationsObserved += 1;
        else counters.unknownMutationsObserved += 1; }
      return undefined; } catch { counters.internalErrors += 1;
      markUnavailable("after_internal_error");
      return undefined; } };
  const emptyQuery = (status, reason, detail = {}) => freezeDeep({ schema: DISCOVERY_SCHEMA, hostOnly: true, advisory: true, status, reason, path: detail.path ?? null, sessionId: detail.sessionId ?? null,
    workspaceRevision: detail.workspaceRevision ?? null, direction: detail.direction ?? "both", depth: detail.depth ?? 1, limit: detail.limit ?? 0, forward: [], reverse: [], dynamic: [],
    flags: { stale: status === FILE_STATE.STALE, unknown: status === FILE_STATE.UNKNOWN || status === "unknown",
      dynamic: false, reExportAmbiguous: false, incomplete: true, truncated: false, reverseIncomplete: detail.direction !== "forward" },
    counts: detail.counts ?? null, coverage: { workspaceScan: false, observedReadsOnly: true, reverseExhaustive: false }, });
  const mergeNodeFlags = (flags, node) => { if (node.flags.dynamic) flags.dynamic = true;
    if (node.flags.unknown) flags.unknown = true;
    if (node.flags.reExportAmbiguous) flags.reExportAmbiguous = true;
    if (node.flags.incomplete || node.parseIncomplete) flags.incomplete = true; };
  const queryHints = (input) => { try { counters.queries += 1;
      if (!workspace) { markUnavailable("missing_workspace"); return emptyQuery("unknown", "missing_workspace"); }
      const allowed = new Set(["sessionId", "path", "direction", "depth", "limit"]);
      if (!isPlainObject(input) || Object.keys(input).some((key) => !allowed.has(key))) return emptyQuery("unknown", "invalid_query");
      if (!validString(input.sessionId, 256)) return emptyQuery("unknown", "missing_session");
      if (!validString(input.path, DISCOVERY_LIMITS.maxPathBytes)) return emptyQuery("unknown", "missing_path", { sessionId: input.sessionId });
      const direction = input.direction === undefined ? "both" : input.direction;
      if (!["forward", "reverse", "both"].includes(direction)) return emptyQuery("unknown", "invalid_direction", { sessionId: input.sessionId });
      const depth = input.depth === undefined ? 1 : input.depth;
      if (!Number.isSafeInteger(depth) || depth < 1 || depth > DISCOVERY_LIMITS.maxQueryDepth) return emptyQuery("unknown", "invalid_depth", { sessionId: input.sessionId });
      const limit = input.limit === undefined ? 16 : input.limit;
      if (!Number.isSafeInteger(limit) || limit < 1 || limit > DISCOVERY_LIMITS.maxQueryResults) return emptyQuery("unknown", "invalid_limit", { sessionId: input.sessionId });
      const record = getWorkspaceRecord();
      const session = record.sessions.get(input.sessionId);
      const baseDetail = { sessionId: input.sessionId, direction, depth, limit, workspaceRevision: record.revision };
      if (!session) { counters.queryNotFound += 1; return emptyQuery("unknown", "path_not_seen", baseDetail); }
      touchSession(record, session);
      const pathKey = normalizeToolPath(input.path, workspace);
      if (pathKey === null || !isLocalPath(pathKey)) { counters.queryNotFound += 1; return emptyQuery("unknown", "path_not_seen", baseDetail); }
      const node = session.files.get(pathKey);
      if (!node) { counters.queryNotFound += 1; return emptyQuery("unknown", "path_not_seen", baseDetail); }
      const observedFiles = session.files.size;
      const counts = { observedFiles };
      if (node.state !== FILE_STATE.PARSED) { if (node.state === FILE_STATE.STALE) counters.queryStale += 1;
        else counters.queryUnknown += 1;
        const status = node.state === FILE_STATE.STALE ? FILE_STATE.STALE : node.state === FILE_STATE.UNKNOWN ? FILE_STATE.UNKNOWN : FILE_STATE.UNSUPPORTED;
        return emptyQuery(status, node.reason || status, { ...baseDetail, path: pathKey, counts }); }
      const forward = [], reverse = [], dynamic = [];
      const flags = { stale: false, unknown: false, dynamic: false, reExportAmbiguous: false, incomplete: false, unresolvedTargets: 0, truncated: false, reverseIncomplete: direction !== "forward" };
      let truncated = false;
      const visited = new Set([pathKey]);
      mergeNodeFlags(flags, node);
      const addDynamicEdges = (fromPath, sourceNode) => { if (!sourceNode || sourceNode.dynamicEdges.length === 0) return;
        for (const edge of sourceNode.dynamicEdges) { if (dynamic.length >= limit) { truncated = true; return; }
          const targetNode = session.files.get(edge.target) || null;
          dynamic.push({ from: fromPath, target: edge.target, dynamic: true, targetSeen: targetNode !== null, targetState: targetNode ? targetNode.state : "not_seen" });
          if (!targetNode) { flags.incomplete = true; flags.unresolvedTargets += 1; } } };
      if (direction !== "reverse") { const queue = [{ path: pathKey, depth: 0 }];
        while (queue.length > 0 && !truncated) { const current = queue.shift();
          const currentNode = session.files.get(current.path);
          if (!currentNode || currentNode.state !== FILE_STATE.PARSED) continue;
          mergeNodeFlags(flags, currentNode);
          addDynamicEdges(current.path, currentNode);
          if (current.depth >= depth) continue;
          for (const edge of currentNode.edges) { if (forward.length >= limit) { truncated = true; break; }
            const targetNode = session.files.get(edge.target) || null;
            const targetSeen = targetNode !== null;
            const targetState = targetNode ? targetNode.state : "not_seen";
            if (!targetSeen) { flags.incomplete = true; flags.unresolvedTargets += 1; }
            else if (targetState !== FILE_STATE.PARSED) flags.incomplete = true;
            if (edge.reexportStar) { flags.reExportAmbiguous = true; flags.incomplete = true; }
            forward.push({ from: current.path, to: edge.target, kind: edge.kind, depth: current.depth + 1, targetSeen, targetState, reexport: edge.reexport === true, ambiguous: edge.ambiguous === true, advisory: true });
            if (targetSeen && targetState === FILE_STATE.PARSED && current.depth + 1 < depth && !visited.has(edge.target)) { visited.add(edge.target);
              queue.push({ path: edge.target, depth: current.depth + 1 }); } } } }
      if (direction !== "forward") { const reverseVisited = new Set([pathKey]);
        const queue = [{ path: pathKey, depth: 0 }];
        while (queue.length > 0 && !truncated) { const current = queue.shift();
          for (const candidate of session.files.values()) { if (candidate.state !== FILE_STATE.PARSED) continue;
            for (const edge of candidate.edges) { if (edge.target !== current.path) continue;
              if (reverse.length >= limit) { truncated = true; break; }
              mergeNodeFlags(flags, candidate);
              if (edge.reexportStar) { flags.reExportAmbiguous = true; flags.incomplete = true; }
              reverse.push({ from: candidate.path, to: current.path, kind: edge.kind, depth: current.depth + 1, targetSeen: true, targetState: candidate.state, reexport: edge.reexport === true,
                ambiguous: edge.ambiguous === true, advisory: true });
              if (current.depth + 1 < depth && !reverseVisited.has(candidate.path)) { reverseVisited.add(candidate.path);
                queue.push({ path: candidate.path, depth: current.depth + 1 }); } }
            if (truncated) break; } }
        flags.reverseIncomplete = true; }
      if (truncated) { flags.truncated = true; counters.queryTruncated += 1; }
      flags.incomplete = flags.incomplete || flags.dynamic || flags.unknown || flags.reExportAmbiguous || flags.truncated || flags.reverseIncomplete || node.flags.incomplete || node.parseIncomplete;
      return freezeDeep({ schema: DISCOVERY_SCHEMA, hostOnly: true, advisory: true, status: "ok", reason: "observed_relative_hints", path: pathKey, sessionId: input.sessionId, workspaceRevision: record.revision,
        direction, depth, limit, forward, reverse, dynamic, flags, counts: { observedFiles, forward: forward.length, reverse: reverse.length, dynamic: dynamic.length },
        coverage: { workspaceScan: false, observedReadsOnly: true, reverseExhaustive: false }, }); } catch { counters.internalErrors += 1;
      markUnavailable("query_internal_error");
      return emptyQuery("unknown", "query_internal_error"); } };
  const capabilities = () => freezeDeep({ schema: DISCOVERY_SCHEMA, mode: "observation_only_advisory", supportedHookNames: [...DISCOVERY_SUPPORTED_HOOKS], observationActive: workspace !== null, workspaceBound: workspace !== null,
    sessionScoped: true, workspaceScoped: true, workspaceScan: false, unapprovedReads: false, filesystemReads: false, modelCalls: false, promptMutation: false, rankingExclusions: false, inventedResolutions: false, permissionChanges: false,
    automaticExecution: false, rawSourceRetained: false, dependencyFree: true, advisoryOnly: true, limits: { ...DISCOVERY_LIMITS }, });
  const snapshot = () => { const workspacesOut = [];
    const stateCounts = { [FILE_STATE.PARSED]: 0, [FILE_STATE.STALE]: 0, [FILE_STATE.UNKNOWN]: 0, [FILE_STATE.UNSUPPORTED]: 0 };
    let sessionCount = 0, fileCount = 0, edgeCount = 0, dynamicEdgeCount = 0;
    for (const record of workspaces.values()) { const sessionsOut = [];
      for (const session of record.sessions.values()) { sessionCount += 1;
        const files = [];
        for (const node of session.files.values()) { fileCount += 1;
          if (hasOwn(stateCounts, node.state)) stateCounts[node.state] += 1;
          edgeCount += node.edgeCount || 0;
          dynamicEdgeCount += node.dynamicEdgeCount || 0;
          files.push({ path: node.path, state: node.state, reason: node.reason || null, extension: node.extension, bytes: node.bytes, revision: node.revision, readOrdinal: node.readOrdinal,
            edgeCount: node.edgeCount || 0, dynamicEdgeCount: node.dynamicEdgeCount || 0, flags: { ...node.flags }, parseIncomplete: node.parseIncomplete === true,
            staleAtRevision: node.staleAtRevision ?? null, unknownAtRevision: node.unknownAtRevision ?? null, staleTool: node.staleTool ?? null, }); }
        files.sort((a, b) => a.path.localeCompare(b.path));
        sessionsOut.push({ sessionId: session.sessionId, fileCount: files.length, callIds: session.calls.size, files }); }
      sessionsOut.sort((a, b) => a.sessionId.localeCompare(b.sessionId));
      workspacesOut.push({ workspaceKey: record.key, revision: record.revision, sessions: sessionsOut }); }
    return freezeDeep({ schema: DISCOVERY_SCHEMA, capabilities: capabilities(), counters: { ...counters }, unavailableReasons: Object.fromEntries(Object.keys(unavailableReasons).sort().map((key) => [key, unavailableReasons[key]])),
      memory: { sessions: sessionCount, files: fileCount, edges: edgeCount, dynamicEdges: dynamicEdgeCount, states: stateCounts, limits: { ...DISCOVERY_LIMITS } }, workspaces: workspacesOut, }); };
  const hooks = { tool: Object.freeze({ "execute.after": onToolAfter }), };
  Object.defineProperties(hooks, { snapshot: { value: snapshot, enumerable: false }, inspect: { value: snapshot, enumerable: false }, capabilities: { value: capabilities, enumerable: false },
    queryHints: { value: queryHints, enumerable: false }, query: { value: queryHints, enumerable: false }, controller: { value: Object.freeze({ snapshot, capabilities, queryHints }), enumerable: false }, });
  return hooks; }
export function createDiscoveryHooks(ctx) { return createDiscoveryController(ctx); }
export default createDiscoveryHooks;
