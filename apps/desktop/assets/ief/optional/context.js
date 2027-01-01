// Athelia optional context helper (self-contained, no imports, no I/O).
//
// Public contract:
//   createContextHooks(ctx) -> { prompt(event), context(event) } (synchronous)
//
// OpenCode 2.6.6's supported `context` hook mutates the outgoing request, but
// exposes no per-record version/execution sequence or trusted restore binding.
// The live hooks therefore stay strictly observation-only: they never mutate
// the event, never write anything, and never call a model/provider. A separate
// pure implementation, `prepareReversibleContext`, requires an explicit host
// binding (identity + revision + no intervening changes) and is tested in
// isolation; the live hooks never invoke it automatically.
//
// Design rules for the reversible implementation:
//   - only exact, complete, plain-text tool observations in the current turn
//     (after the latest real user message), for authorized read-only tools;
//   - every current-turn tool call/result must be a complete, uniquely paired,
//     safely bound observation with matching revision and no intervening change;
//   - never deduplicate unique, similar, error, permission/instruction,
//     reasoning, user, masked/truncated, or structured (json/content/array)
//     data;
//   - keep the native transcript untouched, retain the latest full observation,
//     replace only earlier exact identical observations with a bounded reference,
//     and only when total model-visible bytes strictly decrease;
//   - recovery is lossless, in-memory, bounded, and explicitly releasable.

const SCHEMA = "athelia.optional-context.v1";
const BINDING_SCHEMA = "athelia.optional-context.binding.v1";
const LIVE_MODE = Object.freeze({ OBSERVATION_ONLY: "observation_only" });
const RECOVERY_STATE = Object.freeze({ RETAINED: "retained", RELEASED: "released" });
const SUPPORTED_HOOK_NAMES = Object.freeze(["prompt", "context"]);
const READ_ONLY_TOOL_NAMES = Object.freeze(["read", "glob", "grep"]);
const READ_ONLY_TOOLS = new Set(READ_ONLY_TOOL_NAMES);

const LIMITS = Object.freeze({
  maxSessions: 32,
  maxMessages: 512,
  maxMessageParts: 2048,
  maxObservationsPerTurn: 64,
  maxObservationBytes: 131072,
  maxRecoveryEntries: 32,
  maxRecoveryBytes: 262144,
  maxObservationScanBytes: 524288,
});

const BINDING_KEYS = Object.freeze([
  "noInterveningChanges",
  "observations",
  "revision",
  "schema",
  "sessionID",
  "turnID",
]);
const DESCRIPTOR_KEYS = Object.freeze([
  "authorized",
  "complete",
  "error",
  "identity",
  "masked",
  "readOnly",
  "revision",
  "sequence",
  "truncated",
]);

const observationStates = new WeakMap();

function isPlainObject(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isRecord(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isBoundedString(value, max = 128) {
  return typeof value === "string" && value.length > 0 && value.length <= max;
}

function isSafeInteger(value) {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function validRevision(value) {
  return isBoundedString(value, 256) || isSafeInteger(value);
}

function sameKeys(value, expected) {
  const keys = Object.keys(value).sort();
  return keys.length === expected.length && expected.every((key, index) => key === keys[index]);
}

function utf8Length(text) {
  let bytes = 0;
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff && index + 1 < text.length) {
      const next = text.charCodeAt(index + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        index += 1;
      } else bytes += 3;
    } else bytes += 3;
  }
  return bytes;
}

function clonePlain(value) {
  if (Array.isArray(value)) return value.map(clonePlain);
  if (isPlainObject(value)) {
    const output = {};
    for (const key of Object.keys(value)) {
      Object.defineProperty(output, key, {
        value: clonePlain(value[key]),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    return output;
  }
  return value;
}

function markerText(index) {
  return `[athelia optional-context: identical earlier read-only tool observation omitted; latest full observation retained in this turn; in-memory recovery ref oc-${index}]`;
}

function makeFallback(request, reason, beforeBytes = 0, recoveryLimits = LIMITS) {
  const recovery = makeRecovery(request, request, [], recoveryLimits);
  return Object.freeze({
    schema: SCHEMA,
    changed: false,
    reason,
    prepared: request,
    nativeTranscriptIntact: true,
    inputMutated: false,
    savings: Object.freeze({
      beforeBytes,
      afterBytes: beforeBytes,
      savedBytes: 0,
      positive: false,
    }),
    replacements: Object.freeze([]),
    recovery,
  });
}

function makeRecovery(originalRequest, preparedRequest, records, limits) {
  const entries = new Map();
  let usedBytes = 0;
  let state = RECOVERY_STATE.RETAINED;
  for (const record of records) {
    entries.set(record.token, {
      token: record.token,
      marker: record.marker,
      messageIndex: record.messageIndex,
      partIndex: record.partIndex,
      originalPart: clonePlain(record.originalPart),
      bytes: record.originalBytes,
    });
    usedBytes += record.originalBytes;
  }

  function restore() {
    if (state === RECOVERY_STATE.RELEASED) return null;
    if (entries.size === 0) return originalRequest;
    let restored = preparedRequest;
    const clonedMessages = new Set();
    for (const entry of entries.values()) {
      const message = restored.messages[entry.messageIndex];
      const part = message && Array.isArray(message.content)
        ? message.content[entry.partIndex]
        : null;
      if (
        !part ||
        part.id !== entry.originalPart.id ||
        part.type !== "tool-result" ||
        !isPlainObject(part.result) ||
        part.result.type !== "text" ||
        part.result.value !== entry.marker
      ) {
        return null;
      }
      if (restored === preparedRequest) {
        restored = { ...preparedRequest, messages: preparedRequest.messages.slice() };
      }
      if (!clonedMessages.has(entry.messageIndex)) {
        const current = restored.messages[entry.messageIndex];
        restored.messages[entry.messageIndex] = {
          ...current,
          content: current.content.slice(),
        };
        clonedMessages.add(entry.messageIndex);
      }
      restored.messages[entry.messageIndex].content[entry.partIndex] = clonePlain(entry.originalPart);
    }
    return restored;
  }

  function release() {
    if (state === RECOVERY_STATE.RELEASED) return false;
    state = RECOVERY_STATE.RELEASED;
    entries.clear();
    usedBytes = 0;
    return true;
  }

  function inspect() {
    return Object.freeze({
      maxEntries: limits.maxRecoveryEntries,
      maxBytes: limits.maxRecoveryBytes,
      usedEntries: entries.size,
      usedBytes,
      state,
      released: state === RECOVERY_STATE.RELEASED,
      lossless: true,
      persistent: false,
    });
  }

  return Object.freeze({
    maxEntries: limits.maxRecoveryEntries,
    maxBytes: limits.maxRecoveryBytes,
    get usedEntries() {
      return entries.size;
    },
    get usedBytes() {
      return usedBytes;
    },
    get released() {
      return state === RECOVERY_STATE.RELEASED;
    },
    restore,
    release,
    inspect,
  });
}

function parseLimits(options) {
  if (options === undefined) {
    return {
      ok: true,
      value: {
        maxRecoveryEntries: LIMITS.maxRecoveryEntries,
        maxRecoveryBytes: LIMITS.maxRecoveryBytes,
      },
    };
  }
  if (!isPlainObject(options)) return { ok: false };
  const keys = Object.keys(options);
  if (keys.some((key) => key !== "maxRecoveryEntries" && key !== "maxRecoveryBytes")) {
    return { ok: false };
  }
  const maxRecoveryEntries =
    options.maxRecoveryEntries === undefined ? LIMITS.maxRecoveryEntries : options.maxRecoveryEntries;
  const maxRecoveryBytes =
    options.maxRecoveryBytes === undefined ? LIMITS.maxRecoveryBytes : options.maxRecoveryBytes;
  if (
    !isSafeInteger(maxRecoveryEntries) ||
    maxRecoveryEntries < 1 ||
    maxRecoveryEntries > 256 ||
    !isSafeInteger(maxRecoveryBytes) ||
    maxRecoveryBytes < 1 ||
    maxRecoveryBytes > 8 * 1024 * 1024
  ) {
    return { ok: false };
  }
  return { ok: true, value: { maxRecoveryEntries, maxRecoveryBytes } };
}

function parseDescriptor(raw, bindingRevision) {
  if (!isPlainObject(raw) || !sameKeys(raw, DESCRIPTOR_KEYS)) return { ok: false };
  if (
    !isBoundedString(raw.identity, 256) ||
    raw.identity.trim().length === 0 ||
    !validRevision(raw.revision) ||
    raw.revision !== bindingRevision ||
    !isSafeInteger(raw.sequence) ||
    raw.authorized !== true ||
    raw.readOnly !== true ||
    raw.complete !== true ||
    raw.masked !== false ||
    raw.truncated !== false ||
    raw.error !== false
  ) {
    return { ok: false };
  }
  return {
    ok: true,
    value: {
      identity: raw.identity,
      revision: raw.revision,
      sequence: raw.sequence,
    },
  };
}

function parseBinding(binding, requestSessionID) {
  if (!isPlainObject(binding) || !sameKeys(binding, BINDING_KEYS)) {
    return { ok: false, reason: "binding_missing_or_invalid" };
  }
  if (
    binding.schema !== BINDING_SCHEMA ||
    !isBoundedString(binding.sessionID) ||
    !isBoundedString(binding.turnID) ||
    !validRevision(binding.revision) ||
    binding.noInterveningChanges !== true ||
    !isPlainObject(binding.observations)
  ) {
    return { ok: false, reason: "binding_missing_or_invalid" };
  }
  if (binding.sessionID !== requestSessionID) {
    return { ok: false, reason: "binding_session_mismatch" };
  }
  const ids = Object.keys(binding.observations);
  if (ids.length > LIMITS.maxObservationsPerTurn) {
    return { ok: false, reason: "binding_observation_limit_exceeded" };
  }
  const descriptors = new Map();
  for (const id of ids) {
    if (!isBoundedString(id, 128)) return { ok: false, reason: "binding_observation_id_invalid" };
    const parsed = parseDescriptor(binding.observations[id], binding.revision);
    if (!parsed.ok) return { ok: false, reason: "binding_observation_unsafe" };
    descriptors.set(id, parsed.value);
  }
  return { ok: true, descriptors, binding };
}

function analyzeRequestMessages(request) {
  if (!isRecord(request)) return { ok: false, reason: "request_invalid" };
  if (!isBoundedString(request.sessionID)) return { ok: false, reason: "session_id_missing" };
  if (!Array.isArray(request.messages)) return { ok: false, reason: "messages_missing" };
  if (request.messages.length === 0 || request.messages.length > LIMITS.maxMessages) {
    return { ok: false, reason: "message_count_unbounded" };
  }
  let latestUser = -1;
  let partCount = 0;
  for (let index = 0; index < request.messages.length; index += 1) {
    const message = request.messages[index];
    if (!isRecord(message) || !Array.isArray(message.content)) {
      return { ok: false, reason: "message_shape_invalid" };
    }
    if (typeof message.role !== "string") return { ok: false, reason: "message_role_invalid" };
    if (message.role === "user") {
      if (!isBoundedString(message.id)) return { ok: false, reason: "user_message_id_missing" };
      latestUser = index;
    } else if (message.role !== "system" && message.role !== "assistant" && message.role !== "tool") {
      return { ok: false, reason: "message_role_invalid" };
    }
    partCount += message.content.length;
    if (partCount > LIMITS.maxMessageParts) return { ok: false, reason: "part_count_unbounded" };
    for (const part of message.content) {
      if (!isRecord(part)) return { ok: false, reason: "part_shape_invalid" };
    }
  }
  if (latestUser < 0) return { ok: false, reason: "no_current_user" };
  return {
    ok: true,
    latestUser,
    turnID: request.messages[latestUser].id,
  };
}

function analyzeTurn(request, descriptors, binding) {
  const pairsById = new Map();
  let lastSequence = -1;
  let beforeBytes = 0;
  // The latest user index is validated by analyzeRequestMessages; find it again
  // so this helper stays independent of caller state.
  let latestUser = -1;
  for (let index = 0; index < request.messages.length; index += 1) {
    if (request.messages[index].role === "user") latestUser = index;
  }
  for (let messageIndex = latestUser + 1; messageIndex < request.messages.length; messageIndex += 1) {
    const message = request.messages[messageIndex];
    if (message.role !== "assistant" && message.role !== "tool") {
      return { ok: false, reason: "unexpected_message_after_user" };
    }
    for (let partIndex = 0; partIndex < message.content.length; partIndex += 1) {
      const part = message.content[partIndex];
      if (part.type !== "tool-call" && part.type !== "tool-result") continue;
      if (!isBoundedString(part.id) || !isBoundedString(part.name)) {
        return { ok: false, reason: "tool_part_identity_invalid" };
      }
      if (part.namespace !== undefined) return { ok: false, reason: "namespaced_tool_not_approved" };
      if (part.providerExecuted === true) {
        return { ok: false, reason: "provider_executed_tool_not_approved" };
      }
      if (!READ_ONLY_TOOLS.has(part.name)) {
        return { ok: false, reason: "tool_not_approved_read_only" };
      }
      if (!descriptors.has(part.id)) return { ok: false, reason: "unbound_tool_activity" };
      const descriptor = descriptors.get(part.id);
      let pair = pairsById.get(part.id);
      if (!pair) {
        pair = { id: part.id, name: part.name, descriptor, call: null, result: null };
        pairsById.set(part.id, pair);
      }
      if (pair.name !== part.name) return { ok: false, reason: "tool_pair_identity_mismatch" };
      if (part.type === "tool-call") {
        if (message.role !== "assistant" || pair.call) {
          return { ok: false, reason: "invalid_tool_call_pair" };
        }
        pair.call = { messageIndex, partIndex };
      } else {
        if (message.role !== "tool" || pair.result) {
          return { ok: false, reason: "invalid_tool_result_pair" };
        }
        if (part.error !== undefined || part.isError === true) {
          return { ok: false, reason: "error_observation" };
        }
        if (
          (Object.hasOwn(part, "masked") && part.masked !== false) ||
          (Object.hasOwn(part, "truncated") && part.truncated !== false) ||
          (isPlainObject(message.metadata) &&
            (message.metadata.masked === true ||
              message.metadata.truncated === true ||
              message.metadata.error === true ||
              message.metadata.isError === true))
        ) {
          return { ok: false, reason: "masked_or_truncated_observation" };
        }
        if (
          !isPlainObject(part.result) ||
          !sameKeys(part.result, ["type", "value"]) ||
          part.result.type !== "text" ||
          typeof part.result.value !== "string" ||
          part.result.value.length === 0
        ) {
          return { ok: false, reason: "structured_or_nontext_tool_result" };
        }
        const bytes = utf8Length(part.result.value);
        beforeBytes += bytes;
        pair.result = {
          messageIndex,
          partIndex,
          text: part.result.value,
          bytes,
          originalPart: part,
        };
      }
    }
  }
  if (pairsById.size === 0) return { ok: false, reason: "no_current_turn_tool_observations" };
  if (pairsById.size > LIMITS.maxObservationsPerTurn) {
    return { ok: false, reason: "turn_observation_limit_exceeded" };
  }
  if (descriptors.size !== pairsById.size) {
    return { ok: false, reason: "binding_observation_unused" };
  }
  const pairs = [];
  for (const pair of pairsById.values()) {
    if (!pair.call || !pair.result) return { ok: false, reason: "incomplete_tool_pair" };
    if (pair.call.messageIndex > pair.result.messageIndex) {
      return { ok: false, reason: "tool_call_after_result" };
    }
    if (pair.descriptor.sequence <= lastSequence) {
      return { ok: false, reason: "binding_sequence_not_increasing" };
    }
    lastSequence = pair.descriptor.sequence;
    if (pair.descriptor.revision !== binding.revision) {
      return { ok: false, reason: "binding_revision_mismatch" };
    }
    pairs.push(pair);
  }
  return { ok: true, pairs, beforeBytes };
}

function applyReplacement(preparedState, messageIndex, partIndex, originalPart, marker) {
  if (preparedState.prepared === preparedState.request) {
    preparedState.prepared = {
      ...preparedState.request,
      messages: preparedState.request.messages.slice(),
    };
  }
  if (!preparedState.clonedMessages.has(messageIndex)) {
    const originalMessage = preparedState.prepared.messages[messageIndex];
    preparedState.prepared.messages[messageIndex] = {
      ...originalMessage,
      content: originalMessage.content.slice(),
    };
    preparedState.clonedMessages.add(messageIndex);
  }
  const replacement = { ...originalPart, result: { type: "text", value: marker } };
  delete replacement.cache;
  delete replacement.native;
  delete replacement.providerMetadata;
  preparedState.prepared.messages[messageIndex].content[partIndex] = replacement;
}

/**
 * Pure, binding-required reversible preparation. Never mutates request/binding.
 * A host must supply a trusted binding with exact session/turn/revision,
 * noInterveningChanges:true, and one descriptor per current-turn tool call ID.
 */
export function prepareReversibleContext(request, binding, options) {
  const messageAnalysis = analyzeRequestMessages(request);
  if (!messageAnalysis.ok) return makeFallback(request, messageAnalysis.reason);
  const limits = parseLimits(options);
  if (!limits.ok) return makeFallback(request, "recovery_options_invalid");
  const parsedBinding = parseBinding(binding, request.sessionID);
  if (!parsedBinding.ok) return makeFallback(request, parsedBinding.reason);
  if (binding.turnID !== messageAnalysis.turnID) {
    return makeFallback(request, "binding_turn_mismatch");
  }
  const turn = analyzeTurn(request, parsedBinding.descriptors, binding);
  if (!turn.ok) return makeFallback(request, turn.reason);

  const groups = new Map();
  let duplicateGroupCount = 0;
  for (const pair of turn.pairs) {
    if (pair.result.bytes > LIMITS.maxObservationBytes) continue;
    const key = `${pair.name}\u0000${pair.descriptor.identity}\u0000${String(pair.descriptor.revision)}\u0000${pair.result.text}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(pair);
  }
  for (const group of groups.values()) {
    if (group.length > 1) duplicateGroupCount += 1;
  }

  const preparedState = {
    request,
    prepared: request,
    clonedMessages: new Set(),
  };
  const records = [];
  const replacements = [];
  let savedBytes = 0;
  let recoveryBytes = 0;
  let tokenIndex = 0;
  for (const group of groups.values()) {
    if (group.length < 2) continue;
    for (let index = 0; index < group.length - 1; index += 1) {
      const pair = group[index];
      if (pair.result.bytes > LIMITS.maxObservationBytes) continue;
      const candidate = markerText(tokenIndex + 1);
      const markerBytes = utf8Length(candidate);
      if (markerBytes >= pair.result.bytes) continue;
      if (records.length >= limits.value.maxRecoveryEntries) continue;
      if (recoveryBytes + pair.result.bytes > limits.value.maxRecoveryBytes) continue;
      const token = `oc-${tokenIndex + 1}`;
      tokenIndex += 1;
      records.push({
        token,
        marker: candidate,
        messageIndex: pair.result.messageIndex,
        partIndex: pair.result.partIndex,
        originalPart: pair.result.originalPart,
        originalBytes: pair.result.bytes,
      });
      replacements.push(Object.freeze({
        token,
        marker: candidate,
        messageIndex: pair.result.messageIndex,
        partIndex: pair.result.partIndex,
        originalBytes: pair.result.bytes,
        markerBytes,
        savedBytes: pair.result.bytes - markerBytes,
        identity: pair.descriptor.identity,
        toolName: pair.name,
        revision: pair.descriptor.revision,
      }));
      recoveryBytes += pair.result.bytes;
      savedBytes += pair.result.bytes - markerBytes;
      applyReplacement(
        preparedState,
        pair.result.messageIndex,
        pair.result.partIndex,
        pair.result.originalPart,
        candidate,
      );
    }
  }

  if (replacements.length === 0 || savedBytes <= 0) {
    const reason = duplicateGroupCount === 0
      ? "no_exact_bound_duplicates"
      : "no_positive_net_savings_within_bounds";
    return makeFallback(request, reason, turn.beforeBytes, limits.value);
  }

  const recovery = makeRecovery(request, preparedState.prepared, records, limits.value);
  return Object.freeze({
    schema: SCHEMA,
    changed: true,
    reason: "exact_bound_duplicates_referenced_latest",
    prepared: preparedState.prepared,
    nativeTranscriptIntact: true,
    inputMutated: false,
    savings: Object.freeze({
      beforeBytes: turn.beforeBytes,
      afterBytes: turn.beforeBytes - savedBytes,
      savedBytes,
      positive: savedBytes > 0,
    }),
    replacements: Object.freeze(replacements),
    recovery,
  });
}

/** Restore a preparation's exact original request, or null after release/invalid state. */
export function restorePreparedContext(preparation) {
  if (!preparation || !preparation.recovery || typeof preparation.recovery.restore !== "function") {
    return null;
  }
  return preparation.recovery.restore();
}

function touchSession(state, sessionID) {
  let entry = state.sessions.get(sessionID);
  if (!entry) {
    if (state.sessions.size >= LIMITS.maxSessions) {
      const oldest = state.sessions.keys().next().value;
      if (oldest !== undefined) state.sessions.delete(oldest);
    }
    entry = {
      sessionID,
      promptEvents: 0,
      contextEvents: 0,
      messagesSeen: 0,
      partsSeen: 0,
      toolResultParts: 0,
      structurallySafeTextObservations: 0,
      unboundExactTextRepeats: 0,
      potentialDuplicateBytes: 0,
      truncatedScans: 0,
      observationErrors: 0,
      bindingAvailable: false,
      reversibleApplied: false,
    };
    state.sessions.set(sessionID, entry);
  } else {
    // Refresh LRU position without retaining any message content.
    state.sessions.delete(sessionID);
    state.sessions.set(sessionID, entry);
  }
  return entry;
}

function observeContext(state, event) {
  try {
    if (!isPlainObject(event) || !isBoundedString(event.sessionID)) {
      state.observationErrors += 1;
      return;
    }
    const entry = touchSession(state, event.sessionID);
    entry.contextEvents += 1;
    if (!Array.isArray(event.messages) || event.messages.length > LIMITS.maxMessages) {
      entry.truncatedScans += 1;
      return;
    }
    let latestUser = -1;
    for (let index = 0; index < event.messages.length; index += 1) {
      const message = event.messages[index];
      if (isRecord(message) && message.role === "user") latestUser = index;
    }
    if (latestUser < 0) return;
    const seenText = new Map();
    let scannedBytes = 0;
    let scannedParts = 0;
    let observedSafe = 0;
    let truncated = false;
    for (let messageIndex = latestUser + 1; messageIndex < event.messages.length; messageIndex += 1) {
      const message = event.messages[messageIndex];
      if (!isRecord(message) || !Array.isArray(message.content)) continue;
      if (
        message.content.length > LIMITS.maxMessageParts ||
        scannedParts + message.content.length > LIMITS.maxMessageParts
      ) {
        entry.truncatedScans += 1;
        truncated = true;
        break;
      }
      scannedParts += message.content.length;
      entry.messagesSeen += 1;
      entry.partsSeen += message.content.length;
      if (message.role !== "tool") continue;
      if (
        isPlainObject(message.metadata) &&
        (message.metadata.masked === true ||
          message.metadata.truncated === true ||
          message.metadata.error === true ||
          message.metadata.isError === true)
      ) {
        continue;
      }
      for (const part of message.content) {
        if (!isRecord(part) || part.type !== "tool-result") continue;
        entry.toolResultParts += 1;
        if (
          !isBoundedString(part.id) ||
          !isBoundedString(part.name) ||
          part.namespace !== undefined ||
          part.providerExecuted === true ||
          !READ_ONLY_TOOLS.has(part.name)
        ) {
          continue;
        }
        if (part.error !== undefined || part.isError === true) continue;
        if (
          (Object.hasOwn(part, "masked") && part.masked !== false) ||
          (Object.hasOwn(part, "truncated") && part.truncated !== false)
        ) {
          continue;
        }
        if (
          !isPlainObject(part.result) ||
          !sameKeys(part.result, ["type", "value"]) ||
          part.result.type !== "text" ||
          typeof part.result.value !== "string" ||
          part.result.value.length === 0
        ) {
          continue;
        }
        const bytes = utf8Length(part.result.value);
        if (bytes > LIMITS.maxObservationBytes) continue;
        if (scannedBytes + bytes > LIMITS.maxObservationScanBytes || observedSafe >= LIMITS.maxObservationsPerTurn) {
          entry.truncatedScans += 1;
          truncated = true;
          break;
        }
        scannedBytes += bytes;
        observedSafe += 1;
        entry.structurallySafeTextObservations += 1;
        const key = `${part.name}\u0000${part.result.value}`;
        const previous = seenText.get(key);
        if (previous === undefined) {
          seenText.set(key, 1);
        } else {
          seenText.set(key, previous + 1);
          entry.unboundExactTextRepeats += 1;
          entry.potentialDuplicateBytes += bytes;
        }
      }
      if (truncated) break;
    }
  } catch {
    state.observationErrors += 1;
  }
}

/**
 * Returns synchronous, observation-only OpenCode session hook callbacks.
 * Enumerable keys are exactly the supported hook names `prompt` and `context`.
 * Registration/disposal is owned by the sibling entry module.
 */
export function createContextHooks(ctx) {
  void ctx;
  const state = {
    observationErrors: 0,
    sessions: new Map(),
  };
  function onPrompt(event) {
    try {
      if (!isPlainObject(event) || !isBoundedString(event.sessionID)) {
        state.observationErrors += 1;
        return;
      }
      const entry = touchSession(state, event.sessionID);
      entry.promptEvents += 1;
    } catch {
      state.observationErrors += 1;
    }
    return undefined;
  }
  function onContext(event) {
    observeContext(state, event);
    return undefined;
  }
  const hooks = Object.freeze({
    prompt: onPrompt,
    context: onContext,
  });
  observationStates.set(hooks, state);
  return hooks;
}

/** Read-only diagnostic snapshot for tests/telemetry (never raw message content). */
export function readContextObservation(hooks) {
  const state = observationStates.get(hooks);
  if (!state) return null;
  return Object.freeze({
    schema: SCHEMA,
    mode: LIVE_MODE.OBSERVATION_ONLY,
    bindingAvailable: false,
    reversibleApplied: false,
    supportedHooks: SUPPORTED_HOOK_NAMES,
    readOnlyToolNames: READ_ONLY_TOOL_NAMES,
    limits: LIMITS,
    observationErrors: state.observationErrors,
    sessions: Object.freeze(Array.from(state.sessions.values(), (entry) => Object.freeze({ ...entry }))),
  });
}

export const OPTIONAL_CONTEXT_LIMITS = LIMITS;
export const OPTIONAL_CONTEXT_SUPPORTED_HOOKS = SUPPORTED_HOOK_NAMES;
export const OPTIONAL_CONTEXT_BINDING_SCHEMA = BINDING_SCHEMA;
