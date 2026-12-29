// Athelia IEF host-owned receipt boundary (OpenCode server plugin).
//
// The desktop installs this module into an app-owned plugin directory and adds
// that directory to the sidecar's OPENCODE_CONFIG_CONTENT `plugins` array. This
// module owns the registration, the real prompt/durable-sequence binding, and
// publication. It never infers mechanisms from model text, tool output, diffs or
// transcripts.
//
// No publisher, binding, derived receipt capability, global, or dynamic import
// exists. The build-owned producer below is compiled into this asset and is the
// only producer. It observes K2 stable-prefix reuse; it does not mutate the
// current request, call a model, grant writes, or claim cache hits/money.
// Only an exact full `athelia.ief.turn.v1` receipt whose session, turn and
// revision match the private current binding and whose real execution sequence
// has been observed can be published.
//
// This boundary is evidence display, not authority: it grants no permission,
// edits no file, changes no prompt/provider and never claims verification.

const RPC_ID = "athelia.ief";
const RECEIPT_EVENT = "receipt";
const SCHEMA = "athelia.ief.turn.v1";
// Build-owned producer seam. This is the first build-owned producer: K2 stable
// prefix observation only. It is compiled into this asset; nothing is loaded
// from environment, config, workspace, or another plugin.
const BUILD_PRODUCER = Object.freeze({
  id: "athelia.ief.host.k2",
  version: 1,
  mechanism: "stable_prefix_observation",
});
const READY_EVENT = "ready";
const HOST_SCHEMA = "athelia.ief.host.v1";
const READY_PAYLOAD = Object.freeze({
  schema: HOST_SCHEMA,
  producer: "athelia.ief.host",
});
const MAX_MECHANISMS = 16;
const MAX_METRICS = 16;
const MAX_CODE_BYTES = 64;
const MAX_SESSIONS = 32;
const STATES = new Set(["applied", "skipped", "blocked", "unknown"]);
const EXECUTION_TYPES = [
  "session.execution.started",
  "session.execution.succeeded",
  "session.execution.failed",
  "session.execution.interrupted",
];
const EVENT_TYPES = [
  ...EXECUTION_TYPES,
  "session.deleted",
  "session.revert.committed",
];

const PHASE = Object.freeze({
  STARTING: "starting",
  ACTIVE: "active",
  FAILED: "failed",
  DISPOSED: "disposed",
});

function validCode(value) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= MAX_CODE_BYTES &&
    /^[A-Za-z0-9._:-]+$/.test(value)
  );
}

function sanitizeMechanisms(value) {
  if (!Array.isArray(value) || value.length < 1 || value.length > MAX_MECHANISMS) {
    return { ok: false, reason: "invalid_mechanisms" };
  }
  const ids = new Set();
  const mechanisms = [];
  for (const entry of value) {
    if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
      return { ok: false, reason: "invalid_mechanism" };
    }
    const keys = Object.keys(entry);
    if (
      keys.length !== 3 ||
      !Object.hasOwn(entry, "id") ||
      !Object.hasOwn(entry, "state") ||
      !Object.hasOwn(entry, "reason")
    ) {
      return { ok: false, reason: "invalid_mechanism" };
    }
    const { id, state, reason } = entry;
    if (!validCode(id) || !validCode(reason) || !STATES.has(state) || ids.has(id)) {
      return { ok: false, reason: "invalid_mechanism" };
    }
    ids.add(id);
    mechanisms.push({ id, state, reason });
  }
  return { ok: true, value: mechanisms };
}

function sanitizeMetrics(value) {
  if (value === undefined) return { ok: true };
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return { ok: false, reason: "invalid_metrics" };
  }
  const keys = Object.keys(value);
  if (keys.length > MAX_METRICS) return { ok: false, reason: "invalid_metrics" };
  const metrics = {};
  for (const key of keys) {
    if (
      key === "__proto__" ||
      key === "constructor" ||
      key === "prototype" ||
      !validCode(key)
    ) {
      return { ok: false, reason: "invalid_metrics" };
    }
    const number = value[key];
    if (
      typeof number !== "number" ||
      !Number.isFinite(number) ||
      number < 0
    ) {
      return { ok: false, reason: "invalid_metrics" };
    }
    metrics[key] = number;
  }
  return { ok: true, value: metrics };
}

function validateReceipt(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return { ok: false, reason: "invalid_receipt" };
  }
  const keys = Object.keys(value);
  if (
    keys.some(
      (key) =>
        key !== "schema" &&
        key !== "sessionId" &&
        key !== "turnId" &&
        key !== "revision" &&
        key !== "mechanisms" &&
        key !== "metrics",
    )
  ) {
    return { ok: false, reason: "unknown_receipt_key" };
  }
  if (value.schema !== SCHEMA) return { ok: false, reason: "invalid_schema" };
  if (typeof value.sessionId !== "string" || value.sessionId.length === 0) {
    return { ok: false, reason: "invalid_session" };
  }
  if (typeof value.turnId !== "string" || value.turnId.length === 0) {
    return { ok: false, reason: "invalid_turn" };
  }
  if (
    typeof value.revision !== "number" ||
    !Number.isSafeInteger(value.revision) ||
    value.revision < 0
  ) {
    return { ok: false, reason: "invalid_revision" };
  }
  const mechanisms = sanitizeMechanisms(value.mechanisms);
  if (!mechanisms.ok) return mechanisms;
  const metrics = sanitizeMetrics(value.metrics);
  if (!metrics.ok) return metrics;
  return {
    ok: true,
    value: {
      schema: SCHEMA,
      sessionId: value.sessionId,
      turnId: value.turnId,
      revision: value.revision,
      mechanisms: mechanisms.value,
      ...(metrics.value === undefined ? {} : { metrics: metrics.value }),
    },
  };
}

const receiptSchema = {
  "~standard": {
    version: 1,
    vendor: "athelia",
    validate(value) {
      const checked = validateReceipt(value);
      return checked.ok
        ? { value: checked.value }
        : { issues: [{ message: checked.reason }] };
    },
  },
};

function validateReady(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const keys = Object.keys(value);
  return (
    keys.length === 2 &&
    value.schema === HOST_SCHEMA &&
    value.producer === "athelia.ief.host"
  );
}

const readySchema = {
  "~standard": {
    version: 1,
    vendor: "athelia",
    validate(value) {
      return validateReady(value)
        ? { value: { schema: HOST_SCHEMA, producer: "athelia.ief.host" } }
        : { issues: [{ message: "invalid_ready" }] };
    },
  },
};

/** Exactly comparable system text segments, or null when the hook shape is not safe. */
function comparableSystemText(request) {
  const system = request && typeof request === "object" ? request.system : undefined;
  if (!Array.isArray(system) || system.length === 0) return null;
  const texts = [];
  for (const part of system) {
    if (
      part === null ||
      typeof part !== "object" ||
      part.type !== "text" ||
      typeof part.text !== "string"
    ) {
      return null;
    }
    texts.push(part.text);
  }
  return texts;
}

/** Model/agent identity for comparability; null means abstain, not compare. */
function comparabilityKey(request) {
  if (!request || typeof request !== "object") return null;
  const agent =
    typeof request.agent === "string"
      ? request.agent
      : request.agent && typeof request.agent.id === "string"
        ? request.agent.id
        : null;
  const model = request.model;
  const modelKey =
    typeof model === "string"
      ? model
      : model &&
          typeof model.providerID === "string" &&
          typeof model.id === "string"
        ? `${model.providerID}/${model.id}`
        : null;
  return agent && modelKey ? `${agent}\u0000${modelKey}` : null;
}

/** Bounded non-cryptographic digest; no raw text is retained. */
function digestText(texts) {
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  let h3 = 0x9e3779b9;
  let h4 = 0x85ebca6b;
  for (const text of texts) {
    const framed = `${text.length}:${text}`;
    for (let i = 0; i < framed.length; i++) {
      const code = framed.charCodeAt(i);
      h1 = Math.imul(h1 ^ code, 16777619) >>> 0;
      h2 = Math.imul(h2 ^ (code + 0x9e), 2246822519) >>> 0;
      h3 = Math.imul(h3 ^ (code + 0x3c6), 3266489917) >>> 0;
      h4 = Math.imul(h4 ^ (code + 0x1b), 668265263) >>> 0;
    }
    h1 = Math.imul(h1 ^ 0x7f, 16777619) >>> 0;
    h2 = Math.imul(h2 ^ 0x7f, 2246822519) >>> 0;
    h3 = Math.imul(h3 ^ 0x7f, 3266489917) >>> 0;
    h4 = Math.imul(h4 ^ 0x7f, 668265263) >>> 0;
  }
  return [h1, h2, h3, h4]
    .map((lane) => lane.toString(16).padStart(8, "0"))
    .join("");
}

function durableSeq(event, sessionId) {
  const durable = event && typeof event === "object" ? event.durable : undefined;
  if (!durable || typeof durable !== "object") return undefined;
  if (durable.aggregateID !== sessionId) return undefined;
  const seq = durable.seq;
  return Number.isSafeInteger(seq) && seq >= 0 ? seq : undefined;
}

function receiptSignature(receipt) {
  const metrics = receipt.metrics
    ? Object.keys(receipt.metrics)
        .sort()
        .map((key) => [key, receipt.metrics[key]])
    : null;
  return JSON.stringify([
    receipt.sessionId,
    receipt.turnId,
    receipt.revision,
    receipt.mechanisms,
    metrics,
  ]);
}

function observationReceipt(state, sessionId) {
  const current = state.turns.get(sessionId);
  const observation = state.observations.get(sessionId);
  if (
    !current ||
    !current.executed ||
    current.closed ||
    !observation ||
    observation.turnId !== current.turnId ||
    observation.revision !== current.revision
  ) {
    return null;
  }
  const first = observation.requests <= 1;
  const inventory = observation.inventory;
  const paired = inventory ? inventory.toolPairIds.length : 0;
  const inventoryReason = !inventory
    ? "record_inventory_unavailable"
    : inventory.complete
      ? "record_version_metadata_absent"
      : "record_inventory_incomplete";
  return {
    schema: SCHEMA,
    sessionId,
    turnId: current.turnId,
    revision: current.revision,
    mechanisms: [
      {
        id: BUILD_PRODUCER.mechanism,
        state: first ? "skipped" : "unknown",
        reason: first
          ? "no_prior_request"
          : observation.lastReused
            ? "prefix_reused"
            : "prefix_changed",
      },
      { id: "context_record_inventory", state: "unknown", reason: inventoryReason },
    ],
    metrics: {
      observed_requests: observation.requests,
      reused_prefixes: observation.reused,
      changed_prefixes: observation.changed,
      comparability_resets: observation.resets ?? 0,
      user_request_records: 1,
      paired_tool_records: paired,
    },
  };
}

function newState() {
  return {
    phase: PHASE.STARTING,
    turns: new Map(),
    emitter: null,
    hookDispose: null,
    contextDispose: null,
    observations: new Map(),
    abort: new AbortController(),
    result: null,
  };
}

function disposeEffects(state) {
  return [
    { type: "abort-stream", abort: state.abort },
    { type: "dispose-hook", dispose: state.hookDispose },
    { type: "dispose-context", dispose: state.contextDispose },
    { type: "dispose-rpc", emitter: state.emitter },
  ];
}

function fail(state) {
  if (state.phase === PHASE.FAILED || state.phase === PHASE.DISPOSED) return [];
  state.phase = PHASE.FAILED;
  state.turns.clear();
  state.observations.clear();
  return disposeEffects(state);
}

// One explicit transition function. Async completions re-enter as events; effects
// are returned for the caller to run, never performed inside the transition.
function step(state, event) {
  state.result = null;
  switch (event.type) {
    case "registered":
      if (state.phase !== PHASE.STARTING) return [];
      state.emitter = event.emitter;
      return [];
    case "hook":
      if (state.phase !== PHASE.STARTING && state.phase !== PHASE.ACTIVE) return [];
      if (event.kind === "context") {
        state.contextDispose =
          typeof event.dispose === "function" ? event.dispose : null;
      } else {
        state.hookDispose =
          typeof event.dispose === "function" ? event.dispose : null;
      }
      return [];
    case "ready":
      if (state.phase !== PHASE.STARTING) return [];
      state.phase = PHASE.ACTIVE;
      return [];
    case "prompt": {
      if (state.phase !== PHASE.ACTIVE) return [];
      const { sessionId, turnId } = event;
      if (typeof sessionId !== "string" || !sessionId || typeof turnId !== "string" || !turnId) return [];
      const current = state.turns.get(sessionId);
      if (current && current.turnId === turnId) return [];
      state.turns.delete(sessionId);
      state.turns.set(sessionId, {
        turnId,
        revision: 0,
        sequenceSeen: false,
        executed: false,
        closed: false,
        publishing: null,
        lastSignature: null,
      });
      while (state.turns.size > MAX_SESSIONS) {
        const oldest = state.turns.keys().next().value;
        if (oldest === undefined) break;
        state.turns.delete(oldest);
      }
      return [];
    }
    case "execution": {
      if (state.phase !== PHASE.ACTIVE) return [];
      const current = state.turns.get(event.sessionId);
      if (!current) return [];
      if (event.phase === "started") {
        if (!Number.isSafeInteger(event.seq) || event.seq < 0) return [];
        if (current.sequenceSeen && event.seq <= current.revision) return [];
        current.sequenceSeen = true;
        current.revision = event.seq;
        current.executed = true;
        current.closed = false;
        current.publishing = null;
        current.lastSignature = null;
        return [];
      }
      // Terminal events close the active started execution but never move the
      // revision, rebind a turn, or relabel an old observation. A terminal
      // event with a sequence at/below the bound started event belongs to an
      // older execution and is ignored.
      if (
        event.phase === "terminal" &&
        current.executed &&
        !current.closed &&
        Number.isSafeInteger(event.seq) &&
        event.seq > current.revision
      ) {
        current.closed = true;
      }
      return [];
    }
    case "clear":
      if (typeof event.sessionId === "string") {
        state.turns.delete(event.sessionId);
        state.observations.delete(event.sessionId);
      }
      return [];
    case "context": {
      if (state.phase !== PHASE.ACTIVE) return [];
      const current = state.turns.get(event.sessionId);
      if (
        !current ||
        !current.executed ||
        current.closed ||
        current.turnId !== event.turnId ||
        current.revision !== event.revision ||
        typeof event.comparisonKey !== "string"
      ) {
        return [];
      }
      const prior = state.observations.get(event.sessionId);
      if (!prior && state.observations.size >= MAX_SESSIONS) {
        const oldest = state.observations.keys().next().value;
        if (oldest !== undefined) state.observations.delete(oldest);
      }
      const sameComparability =
        prior && prior.comparisonKey === event.comparisonKey;
      const reused = Boolean(sameComparability && prior.digest === event.digest);
      const entry = sameComparability
        ? prior
        : {
            requests: 0,
            reused: 0,
            changed: 0,
            resets: prior ? (prior.resets ?? 0) + 1 : 0,
            lastReused: false,
          };
      if (sameComparability) {
        if (reused) entry.reused += 1;
        else entry.changed += 1;
      }
      entry.requests += 1;
      entry.digest = event.digest;
      entry.comparisonKey = event.comparisonKey;
      entry.turnId = current.turnId;
      entry.revision = current.revision;
      entry.lastReused = reused;
      entry.inventory = event.inventory;
      state.observations.set(event.sessionId, entry);
      return [];
    }
    case "receipt": {
      if (state.phase !== PHASE.ACTIVE || !state.emitter) {
        state.result = { ok: false, reason: "host_inactive" };
        return [];
      }
      const checked = validateReceipt(event.receipt);
      if (!checked.ok) {
        state.result = checked;
        return [];
      }
      const receipt = checked.value;
      const current = state.turns.get(receipt.sessionId);
      if (!current) {
        state.result = { ok: false, reason: "unbound_turn" };
        return [];
      }
      if (!current.executed) {
        state.result = { ok: false, reason: "unbound_execution" };
        return [];
      }
      if (
        receipt.turnId !== current.turnId ||
        receipt.revision !== current.revision
      ) {
        state.result = { ok: false, reason: "stale_binding" };
        return [];
      }
      if (current.publishing !== null) {
        state.result = { ok: false, reason: "duplicate_in_flight" };
        return [];
      }
      const signature = receiptSignature(receipt);
      if (current.lastSignature === signature) {
        state.result = { ok: false, reason: "duplicate_receipt" };
        return [];
      }
      current.publishing = signature;
      state.result = {
        ok: true,
        turnId: current.turnId,
        revision: current.revision,
      };
      return [
        {
          type: "emit",
          sessionId: receipt.sessionId,
          receipt,
          signature,
        },
      ];
    }
    case "published": {
      const current = state.turns.get(event.sessionId);
      if (current && current.publishing === event.signature) {
        current.publishing = null;
        current.lastSignature = event.signature;
      }
      return [];
    }
    case "publish-stale": {
      const current = state.turns.get(event.sessionId);
      if (current && current.publishing === event.signature) {
        current.publishing = null;
      }
      return [];
    }
    case "failed":
      return fail(state);
    case "dispose":
      if (state.phase === PHASE.DISPOSED) return [];
      state.phase = PHASE.DISPOSED;
      state.turns.clear();
      state.observations.clear();
      return disposeEffects(state);
    default:
      return [];
  }
}

function runEffect(state, effect) {
  switch (effect.type) {
    case "abort-stream":
      try {
        effect.abort.abort();
      } catch {}
      return;
    case "dispose-hook":
      try {
        return effect.dispose?.();
      } catch {
        return;
      }
    case "dispose-context":
      try {
        return effect.dispose?.();
      } catch {
        return;
      }
    case "dispose-rpc":
      try {
        return effect.emitter?.dispose?.();
      } catch {
        return;
      }
    default:
      return;
  }
}

async function runEffects(state, effects) {
  for (const effect of effects) {
    if (effect.type === "emit") {
      if (state.phase !== PHASE.ACTIVE || !state.emitter) return false;
      const current = state.turns.get(effect.sessionId);
      if (
        !current ||
        current.turnId !== effect.receipt.turnId ||
        current.revision !== effect.receipt.revision ||
        current.publishing !== effect.signature
      ) {
        const stale = step(state, {
          type: "publish-stale",
          sessionId: effect.sessionId,
          signature: effect.signature,
        });
        await runEffects(state, stale);
        return false;
      }
      try {
        await state.emitter.events.emit(RECEIPT_EVENT, effect.receipt);
        const done = step(state, {
          type: "published",
          sessionId: effect.sessionId,
          signature: effect.signature,
        });
        await runEffects(state, done);
        return true;
      } catch {
        const failed = step(state, { type: "failed" });
        await runEffects(state, failed);
        return false;
      }
    }
    const pending = runEffect(state, effect);
    if (pending && typeof pending.then === "function") await pending;
  }
  return true;
}

export default {
  id: "athelia.ief.host",
  async setup(ctx) {
    const state = newState();
    // This build embeds the K2 observation producer. The guard remains so a
    // build with no owned producer registers nothing.
    if (!BUILD_PRODUCER) return () => {};
    const publish = async (receipt) => {
      if (state.phase !== PHASE.ACTIVE || !state.emitter) {
        return { ok: false, reason: "host_inactive" };
      }
      try {
        await state.emitter.events.emit(READY_EVENT, READY_PAYLOAD);
      } catch {
        const failed = step(state, { type: "failed" });
        await runEffects(state, failed);
        return { ok: false, reason: "emit_failed" };
      }
      const effects = step(state, { type: "receipt", receipt });
      const outcome = state.result;
      if (effects.length === 0) return outcome;
      const emitted = await runEffects(state, effects);
      if (state.phase !== PHASE.ACTIVE) {
        return { ok: false, reason: "emit_failed" };
      }
      if (!emitted) return { ok: false, reason: "stale_binding" };
      return outcome;
    };
    const binding = (sessionId) => {
      const current = state.turns.get(sessionId);
      return current
        ? { sessionId, turnId: current.turnId, revision: current.revision }
        : null;
    };

    try {
      const emitter = await ctx.rpc.register(
        {
          id: RPC_ID,
          methods: {},
          events: {
            [RECEIPT_EVENT]: { schema: receiptSchema },
            [READY_EVENT]: { schema: readySchema },
          },
        },
        {},
      );
      await runEffects(state, step(state, { type: "registered", emitter }));
      await state.emitter.events.emit(READY_EVENT, READY_PAYLOAD);

      const hookDispose = await ctx.session.hook("prompt", (event) => {
        if (!event || typeof event !== "object") return;
        const effects = step(state, {
          type: "prompt",
          sessionId: event.sessionID,
          turnId: event.messageID,
        });
        if (effects.length > 0) void runEffects(state, effects);
      });
      await runEffects(state, step(state, { type: "hook", dispose: hookDispose }));

      const contextDispose = await ctx.session.hook("context", (request) => {
        if (state.phase !== PHASE.ACTIVE || !request || typeof request !== "object") {
          return;
        }
        const sessionId =
          typeof request.sessionID === "string" ? request.sessionID : "";
        const current = state.turns.get(sessionId);
        if (!current || !current.executed || current.closed) return;
        const inventory = recordInventory(request, current.turnId, current.revision);
        const key = comparabilityKey(request);
        if (!inventory || !key) return;
        const texts = comparableSystemText(request);
        if (texts === null) return;
        const effects = step(state, {
          type: "context",
          sessionId,
          turnId: inventory.userId,
          revision: current.revision,
          comparisonKey: key,
          digest: digestText(texts),
          inventory,
        });
        if (effects.length > 0) void runEffects(state, effects);
        const receipt = observationReceipt(state, sessionId);
        if (receipt) void publish(receipt);
      });
      await runEffects(
        state,
        step(state, { type: "hook", kind: "context", dispose: contextDispose }),
      );
      await runEffects(state, step(state, { type: "ready" }));

      const stream = (async () => {
        for await (const event of ctx.event.subscribe({
          types: EVENT_TYPES,
          signal: state.abort.signal,
        })) {
          if (state.phase !== PHASE.ACTIVE) continue;
          const data = event?.data && typeof event.data === "object" ? event.data : {};
          const sessionId =
            typeof data.sessionID === "string" ? data.sessionID : undefined;
          if (!sessionId) continue;
          if (
            event.type === "session.deleted" ||
            event.type === "session.revert.committed"
          ) {
            const effects = step(state, { type: "clear", sessionId });
            await runEffects(state, effects);
            continue;
          }
          if (!EXECUTION_TYPES.includes(event.type)) continue;
          const seq = durableSeq(event, sessionId);
          if (seq === undefined) continue;
          const effects = step(state, {
            type: "execution",
            sessionId,
            phase: event.type === "session.execution.started" ? "started" : "terminal",
            seq,
          });
          await runEffects(state, effects);
        }
        const ended = step(state, { type: "failed" });
        await runEffects(state, ended);
      })().catch(async () => {
        const effects = step(state, { type: "failed" });
        await runEffects(state, effects);
      });

      return () => {
        const effects = step(state, { type: "dispose" });
        void runEffects(state, effects);
        void stream;
      };
    } catch {
      const effects = step(state, { type: "failed" });
      await runEffects(state, effects);
      return () => {};
    }
  },
};
