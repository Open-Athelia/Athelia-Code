// Gated server entry for the separate app-owned memory plugin directory.
//
// Loaded only when the host managed-sidecar loader opts in with
// ATHELIA_IEF_MEMORY_PLUGIN=1 and has an authenticated host-derived account
// scope plus a native-trusted workspace. The optional memory workflow stays
// unavailable (no /memory command) when trust, account scope, loader markers, or
// required APIs are absent. The wrapper narrows the OpenCode context to the APIs
// memory needs and gates every command/form/storage operation against the
// host-published trust snapshot and matching account-scope snapshots.

import memoryPlugin from "./memory.js";
import {
  captureWorkspaceDirectory,
  createFactoryContext,
  memoryLoaderMarked,
  memoryScopeBinding,
  readMemoryAccountScope,
  watchMemoryChanges,
  workspaceIsTrusted,
} from "./trust-gate.js";

const PLUGIN_ID = "athelia.ief.memory";
const UNAVAILABLE_MESSAGE = "Memory is unavailable: trusted workspace and account scope are not established.";

function createGatedContext(ctx, assertAvailable, isEligible, teardown) {
  const factoryContext = createFactoryContext(ctx);
  const sourceSession = ctx && typeof ctx === "object" ? ctx.session : undefined;
  const sourceForm = sourceSession && typeof sourceSession === "object" ? sourceSession.form : undefined;
  const sourceCommand = ctx && typeof ctx === "object" ? ctx.command : undefined;
  const sourceStorage = ctx && typeof ctx === "object" ? ctx.storage : undefined;

  const recheck = () => {
    if (!isEligible()) {
      void teardown();
      throw new Error(UNAVAILABLE_MESSAGE);
    }
  };

  const session = {
    get: async (input) => {
      assertAvailable();
      const value = await sourceSession.get(input);
      recheck();
      return value;
    },
    form: {
      create: async (input) => {
        assertAvailable();
        const created = await sourceForm.create(input);
        if (!isEligible()) {
          try {
            await sourceForm.cancel({
              sessionID: input && typeof input === "object" ? input.sessionID : undefined,
              formID: created && typeof created === "object" ? created.id : undefined,
              message: "Memory plugin disposed",
            });
          } catch {}
          assertAvailable();
        }
        return created;
      },
      get: async (input) => {
        assertAvailable();
        const detail = await sourceForm.get(input);
        recheck();
        return detail;
      },
      // Cleanup/disposal must always be able to cancel an already-open review form.
      cancel: (input) => sourceForm.cancel(input),
    },
  };

  const command = {
    transform: (callback) =>
      sourceCommand.transform((editor) => {
        const gatedEditor = {
          add(definition) {
            if (!definition || typeof definition !== "object" || typeof definition.execute !== "function") {
              throw new TypeError("memory command definition is invalid");
            }
            editor.add({
              ...definition,
              execute: async (input) => {
                assertAvailable();
                return definition.execute(input);
              },
            });
          },
        };
        return callback ? callback(gatedEditor) : undefined;
      }),
  };

  const storage =
    sourceStorage &&
    typeof sourceStorage.get === "function" &&
    typeof sourceStorage.set === "function"
      ? {
          get: async (key) => {
            assertAvailable();
            const value = await sourceStorage.get(key);
            recheck();
            return value;
          },
          set: async (key, value) => {
            assertAvailable();
            return sourceStorage.set(key, value);
          },
        }
      : undefined;

  return {
    location: factoryContext.location,
    command,
    session,
    ...(storage === undefined ? {} : { storage }),
  };
}

export default {
  id: PLUGIN_ID,
  async setup(ctx) {
    const workspaceDirectory = captureWorkspaceDirectory(ctx);
    const factoryContext = createFactoryContext(ctx);
    const accountScope = readMemoryAccountScope();
    const scopeBinding = accountScope ? memoryScopeBinding(accountScope) : null;
    if (
      !workspaceDirectory ||
      !accountScope ||
      !scopeBinding ||
      !memoryLoaderMarked() ||
      !workspaceIsTrusted(workspaceDirectory)
    ) {
      return () => {};
    }

    const sourceSession = ctx && typeof ctx === "object" ? ctx.session : undefined;
    const sourceForm = sourceSession && typeof sourceSession === "object" ? sourceSession.form : undefined;
    const sourceCommand = ctx && typeof ctx === "object" ? ctx.command : undefined;
    const location = factoryContext.location;
    if (
      typeof sourceCommand?.transform !== "function" ||
      typeof sourceSession?.get !== "function" ||
      typeof sourceForm?.create !== "function" ||
      typeof sourceForm?.get !== "function" ||
      typeof sourceForm?.cancel !== "function" ||
      !location ||
      typeof location.directory !== "string" ||
      !location.project ||
      typeof location.project.id !== "string"
    ) {
      return () => {};
    }

    let active = true;
    let cleanup = null;
    let teardownTask = null;
    const isEligible = () => {
      if (!active) return false;
      const current = memoryScopeBinding(accountScope);
      return (
        Boolean(current && current.generation === scopeBinding.generation) &&
        workspaceIsTrusted(workspaceDirectory)
      );
    };

    const teardown = () => {
      if (teardownTask) return teardownTask;
      active = false;
      const current = cleanup;
      cleanup = null;
      teardownTask = (async () => {
        if (typeof current === "function") {
          try {
            await current();
          } catch {}
        }
      })();
      return teardownTask;
    };

    const assertAvailable = () => {
      if (!isEligible()) {
        void teardown();
        throw new Error(UNAVAILABLE_MESSAGE);
      }
    };

    const gatedContext = createGatedContext(ctx, assertAvailable, isEligible, teardown);
    try {
      cleanup = await memoryPlugin.setup(gatedContext);
    } catch {
      active = false;
      cleanup = null;
      return () => {};
    }
    if (!isEligible() || typeof cleanup !== "function") {
      await teardown();
      return () => {};
    }

    const closeWatch = watchMemoryChanges((failed) => {
      if (failed || !isEligible()) void teardown();
    });

    return async () => {
      if (closeWatch) {
        try {
          closeWatch();
        } catch {}
      }
      await teardown();
    };
  },
};
