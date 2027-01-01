// Athelia optional IEF server plugin (separate, opt-in, removable).
//
// The desktop managed-sidecar loader deploys this file as `server.js` beside the
// app-owned sibling modules, then appends that directory to
// OPENCODE_CONFIG_CONTENT.plugins only when the host opt-in is enabled. It is
// never loaded from a workspace, user config directory, or environment path.
//
// This entry owns composition and the native-trust gate only. Native workspace
// trust comes from the host-published app-owned snapshot (never env flags, client
// claims or workspace config). Optional sibling modules are instantiated and
// invoked only while the current canonical workspace is trusted; revocation,
// scope change or trust-file failure tears down their state and stops observation.
// It adds no tools, commands, permission rules, RPC methods, model calls, or
// prompt mutations. Hook callbacks run in returned order and errors (including
// denials) propagate unchanged once active.

import { existsSync } from "node:fs";
import { createContextHooks } from "./context.js";
import { createFreshnessHooks } from "./freshness.js";
import {
  GATE_PHASE,
  captureWorkspaceDirectory,
  createFactoryContext,
  reversibleLoaderMarked,
  watchTrustChanges,
  workspaceIsTrusted,
} from "./trust-gate.js";

const PLUGIN_ID = "athelia.ief.optional";
const MAX_HOOKS = 64;
const MAX_HOOKS_PER_EVENT = 32;
const HOOK_DOMAINS = new Set(["session", "tool"]);
const CALLBACK_KEYS = ["callback", "handler", "fn", "run", "apply"];
const NAME_KEYS = ["name", "hook", "event"];
const DOMAIN_KEYS = ["domain", "surface"];
const UNSAFE_KEYS = new Set(["__proto__", "constructor", "prototype"]);
const HOOK_NAME = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/;
const HOOK_SURFACE = Object.freeze([
  { domain: "session", name: "prompt", key: "session.prompt" },
  { domain: "session", name: "context", key: "session.context" },
  { domain: "tool", name: "execute.before", key: "tool.execute.before" },
  { domain: "tool", name: "execute.after", key: "tool.execute.after" },
]);
const SUPPORTED_HOOK_KEYS = new Set(HOOK_SURFACE.map((hook) => hook.key));

function isPlainObject(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isThenable(value) {
  return value !== null && (typeof value === "object" || typeof value === "function") && typeof value.then === "function";
}

function ownKeys(value) {
  return Object.keys(value).filter((key) => !UNSAFE_KEYS.has(key));
}

function pickKey(object, keys) {
  for (const key of keys) {
    if (Object.hasOwn(object, key)) return key;
  }
  return null;
}

function validHookName(name, label) {
  if (typeof name !== "string" || !HOOK_NAME.test(name)) {
    throw new TypeError(`${label}: invalid hook name`);
  }
  return name;
}

function validDomain(domain, label) {
  if (typeof domain !== "string" || !HOOK_DOMAINS.has(domain)) {
    throw new TypeError(`${label}: unsupported hook domain`);
  }
  return domain;
}

function validOptions(options, label) {
  if (options === undefined) return undefined;
  if (!isPlainObject(options)) throw new TypeError(`${label}: hook options must be a plain object`);
  return { ...options };
}

function createCollector() {
  const hooks = [];
  const cleanups = [];

  const add = (domain, name, callback, options, label) => {
    if (hooks.length >= MAX_HOOKS) throw new TypeError(`${label}: too many hooks`);
    if (typeof callback !== "function") throw new TypeError(`${label}: hook callback must be a function`);
    hooks.push({
      domain: validDomain(domain, label),
      name: validHookName(name, label),
      callback,
      options: validOptions(options, label),
    });
  };

  const addDescriptor = (value, inheritedDomain, inheritedName, label) => {
    if (typeof value === "function") {
      add(inheritedDomain, inheritedName, value, undefined, label);
      return;
    }
    if (!isPlainObject(value)) throw new TypeError(`${label}: unsupported hook descriptor`);
    const keys = ownKeys(value);
    if (keys.length !== Object.keys(value).length) throw new TypeError(`${label}: unsafe hook descriptor key`);
    const callbackKey = pickKey(value, CALLBACK_KEYS);
    if (!callbackKey || typeof value[callbackKey] !== "function") {
      throw new TypeError(`${label}: hook descriptor callback must be a function`);
    }
    const nameKey = pickKey(value, NAME_KEYS);
    const name = inheritedName ?? (nameKey ? value[nameKey] : undefined);
    const domainKey = pickKey(value, DOMAIN_KEYS);
    const domain = inheritedDomain ?? (domainKey ? value[domainKey] : "session");
    add(domain, name, value[callbackKey], value.options, label);
  };

  const collect = (value, defaultDomain, label, depth = 0) => {
    if (depth > 4) throw new TypeError(`${label}: hook result is nested too deeply`);
    if (value === undefined || value === null) return;
    if (isThenable(value)) {
      void Promise.resolve(value).catch(() => {});
      throw new TypeError(`${label}: hook factory must be synchronous`);
    }
    if (typeof value === "function") {
      add(defaultDomain, "context", value, undefined, label);
      return;
    }
    if (Array.isArray(value)) {
      for (const item of value) {
        if (typeof item === "function") add(defaultDomain, "context", item, undefined, label);
        else if (Array.isArray(item)) collect(item, defaultDomain, label, depth + 1);
        else if (isPlainObject(item)) {
          if (pickKey(item, CALLBACK_KEYS) || pickKey(item, NAME_KEYS) || pickKey(item, DOMAIN_KEYS)) {
            addDescriptor(item, defaultDomain, undefined, label);
          } else {
            collect(item, defaultDomain, label, depth + 1);
          }
        } else throw new TypeError(`${label}: unsupported hook entry`);
      }
      return;
    }
    if (!isPlainObject(value)) throw new TypeError(`${label}: unsupported hook result`);

    const keys = ownKeys(value);
    if (keys.length !== Object.keys(value).length) throw new TypeError(`${label}: unsafe hook key`);
    if (keys.length === 0) return;

    if (pickKey(value, CALLBACK_KEYS)) {
      addDescriptor(value, defaultDomain, undefined, label);
      return;
    }
    const cleanupKey = pickKey(value, ["dispose", "cleanup"]);
    if (cleanupKey) {
      if (typeof value[cleanupKey] !== "function") {
        throw new TypeError(`${label}: hook cleanup must be a function`);
      }
      cleanups.push(value[cleanupKey]);
    }
    if (Object.hasOwn(value, "hooks")) {
      collect(value.hooks, defaultDomain, label, depth + 1);
    }
    for (const key of keys) {
      if (key === "hooks" || key === cleanupKey) continue;
      const entry = value[key];
      if (HOOK_DOMAINS.has(key) && !isThenable(entry) && typeof entry !== "function") {
        if (entry === null || (!Array.isArray(entry) && !isPlainObject(entry))) {
          throw new TypeError(`${label}: invalid hook domain map`);
        }
        collect(entry, key, label, depth + 1);
        continue;
      }
      if (typeof entry === "function") {
        add(defaultDomain, key, entry, undefined, label);
        continue;
      }
      if (Array.isArray(entry)) {
        for (const item of entry) addDescriptor(item, defaultDomain, key, label);
        continue;
      }
      if (isPlainObject(entry)) {
        addDescriptor(entry, defaultDomain, key, label);
        continue;
      }
      throw new TypeError(`${label}: unsupported hook value`);
    }
  };

  return { hooks, cleanups, collect };
}

function composeCallbacks(callbacks, label) {
  if (callbacks.length > MAX_HOOKS_PER_EVENT) throw new TypeError(`${label}: too many handlers`);
  return function composedHook(event) {
    let index = 0;
    const next = () => {
      while (index < callbacks.length) {
        // No try/catch: a thrown denial or rejected handler must reach OpenCode
        // unchanged and must prevent later handlers from running.
        const result = callbacks[index++](event);
        if (isThenable(result)) return Promise.resolve(result).then(next);
      }
      return undefined;
    };
    return next();
  };
}

function groupHooks(hooks) {
  const groups = new Map();
  for (const hook of hooks) {
    const optionsKey = hook.options === undefined ? "" : JSON.stringify(hook.options);
    const key = `${hook.domain}\u0000${hook.name}\u0000${optionsKey}`;
    const existing = groups.get(key);
    if (existing) {
      existing.callbacks.push(hook.callback);
    } else {
      groups.set(key, {
        domain: hook.domain,
        name: hook.name,
        options: hook.options,
        callbacks: [hook.callback],
      });
    }
  }
  return [...groups.values()];
}

function assertSynchronousFactory(factory, label, ctx) {
  if (typeof factory !== "function") throw new TypeError(`${label} must export a hook factory`);
  const result = factory(ctx);
  if (isThenable(result)) {
    void Promise.resolve(result).catch(() => {});
    throw new TypeError(`${label} must be synchronous`);
  }
  return result;
}

async function loadDiscoveryFactory() {
  const url = new URL("./discovery.js", import.meta.url);
  if (!existsSync(url)) return null;
  const module = await import("./discovery.js");
  if (!module || typeof module.createDiscoveryHooks !== "function") {
    throw new TypeError("discovery.js must export createDiscoveryHooks");
  }
  return module.createDiscoveryHooks;
}

async function loadMemoryFactory() {
  const url = new URL("./memory.js", import.meta.url);
  if (!existsSync(url)) return null;
  const module = await import("./memory.js");
  if (!module || typeof module.createMemoryHooks !== "function") {
    throw new TypeError("memory.js must export createMemoryHooks");
  }
  return module.createMemoryHooks;
}

async function loadReversibleFactory() {
  if (!reversibleLoaderMarked()) return null;
  const url = new URL("./reversible.js", import.meta.url);
  if (!existsSync(url)) return null;
  const module = await import("./reversible.js");
  if (!module || typeof module.createReversibleHooks !== "function") {
    throw new TypeError("reversible.js must export createReversibleHooks");
  }
  return module.createReversibleHooks;
}

function disposeRuntime(runtime) {
  if (!runtime) return;
  for (const cleanup of [...runtime.cleanups].reverse()) {
    try {
      const pending = cleanup();
      if (isThenable(pending)) void pending.catch(() => {});
    } catch {}
  }
}

/** Build the sibling hook map from a sanitized context; any failure fails closed (null). */
function buildRuntime(factories, factoryContext) {
  const collectors = [];
  try {
    const allHooks = [];
    const cleanups = [];
    for (const entry of factories) {
      const collector = createCollector();
      collectors.push(collector);
      const result = assertSynchronousFactory(entry.factory, `${entry.label} hook factory`, factoryContext);
      collector.collect(result, "session", entry.label);
      allHooks.push(...collector.hooks);
      cleanups.push(...collector.cleanups);
    }
    const handlers = new Map();
    for (const group of groupHooks(allHooks)) {
      const key = `${group.domain}.${group.name}`;
      if (!SUPPORTED_HOOK_KEYS.has(key)) throw new TypeError(`unsupported optional hook ${key}`);
      if (group.options !== undefined && Object.keys(group.options).length > 0) {
        throw new TypeError(`unsupported hook options for ${key}`);
      }
      handlers.set(key, composeCallbacks(group.callbacks, key));
    }
    return { handlers, cleanups };
  } catch {
    for (const collector of collectors) {
      for (const cleanup of [...collector.cleanups].reverse()) {
        try {
          const pending = cleanup();
          if (isThenable(pending)) void pending.catch(() => {});
        } catch {}
      }
    }
    return null;
  }
}

// Explicit trust-gate state machine for one location plugin instance.
function stepGate(state, event) {
  switch (event.type) {
    case "activated":
      if (state.phase === GATE_PHASE.DISPOSED || state.phase === GATE_PHASE.ACTIVE) {
        return { state, effects: [] };
      }
      return { state: { phase: GATE_PHASE.ACTIVE, runtime: event.runtime }, effects: [] };
    case "denied": {
      if (state.phase === GATE_PHASE.DISPOSED) return { state, effects: [] };
      const effects = state.runtime ? [{ type: "teardown", runtime: state.runtime }] : [];
      return { state: { phase: GATE_PHASE.BLOCKED, runtime: null }, effects };
    }
    case "dispose": {
      if (state.phase === GATE_PHASE.DISPOSED) return { state, effects: [] };
      const effects = state.runtime ? [{ type: "teardown", runtime: state.runtime }] : [];
      return { state: { phase: GATE_PHASE.DISPOSED, runtime: null }, effects };
    }
    default:
      return { state, effects: [] };
  }
}

function createTrustGate({ workspaceDirectory, factoryContext, factories }) {
  let state = { phase: GATE_PHASE.WAITING, runtime: null };
  const transition = (event) => {
    const next = stepGate(state, event);
    state = next.state;
    for (const effect of next.effects) {
      if (effect.type === "teardown") disposeRuntime(effect.runtime);
    }
  };
  const revalidate = () => {
    if (state.phase === GATE_PHASE.DISPOSED) return;
    if (!workspaceIsTrusted(workspaceDirectory)) transition({ type: "denied" });
  };
  const ensureActive = () => {
    if (state.phase === GATE_PHASE.DISPOSED) return null;
    if (!workspaceIsTrusted(workspaceDirectory)) {
      transition({ type: "denied" });
      return null;
    }
    if (state.phase === GATE_PHASE.ACTIVE) return state.runtime;
    if (state.phase === GATE_PHASE.WAITING || state.phase === GATE_PHASE.BLOCKED) {
      const runtime = buildRuntime(factories, factoryContext);
      if (!runtime) {
        transition({ type: "denied" });
        return null;
      }
      transition({ type: "activated", runtime });
      return state.runtime;
    }
    return null;
  };
  const dispatch = (key, event) => {
    if (state.phase === GATE_PHASE.DISPOSED) return undefined;
    const runtime = ensureActive();
    if (!runtime) return undefined;
    const handler = runtime.handlers.get(key);
    if (typeof handler !== "function") return undefined;
    return handler(event);
  };
  return {
    dispatch,
    dispose: () => transition({ type: "dispose" }),
    watch: () =>
      watchTrustChanges((failed) => {
        if (failed) transition({ type: "denied" });
        else revalidate();
      }),
  };
}

async function disposeAll(cleanups) {
  let firstError;
  let failed = false;
  for (const cleanup of [...cleanups].reverse()) {
    try {
      await cleanup();
    } catch (error) {
      if (!failed) {
        failed = true;
        firstError = error;
      }
    }
  }
  if (failed) throw firstError;
}

export default {
  id: PLUGIN_ID,
  async setup(ctx) {
    const factories = [
      { label: "context.js", factory: createContextHooks },
      { label: "freshness.js", factory: createFreshnessHooks },
    ];
    const discovery = await loadDiscoveryFactory();
    if (discovery) factories.push({ label: "discovery.js", factory: discovery });
    const memory = await loadMemoryFactory();
    if (memory) factories.push({ label: "memory.js", factory: memory });
    const reversible = await loadReversibleFactory();
    if (reversible) factories.push({ label: "reversible.js", factory: reversible });

    const workspaceDirectory = captureWorkspaceDirectory(ctx);
    const factoryContext = createFactoryContext(ctx);
    const gate = createTrustGate({ workspaceDirectory, factoryContext, factories });
    const registrations = [];
    try {
      for (const hook of HOOK_SURFACE) {
        const domain = ctx && ctx[hook.domain];
        if (!domain || typeof domain.hook !== "function") {
          throw new TypeError(`plugin context cannot register ${hook.domain}.${hook.name} hooks`);
        }
        const registration = await domain.hook(hook.name, (event) => gate.dispatch(hook.key, event));
        if (registration && typeof registration.dispose === "function") {
          registrations.push(registration.dispose);
        }
      }
    } catch (error) {
      try {
        await disposeAll(registrations);
      } catch {}
      gate.dispose();
      throw error;
    }
    const closeWatch = gate.watch();
    return async () => {
      if (closeWatch) {
        try {
          closeWatch();
        } catch {}
      }
      gate.dispose();
      await disposeAll(registrations);
    };
  },
};
