// Build-owned context record adapter (concatenated before athelia-ief-host.js
// at build time; never loaded dynamically or from the workspace).
//
// The real OpenCode 2.6.6 `context` hook exposes stored message/part IDs but no
// per-record version or execution sequence. This adapter therefore projects
// only host-proven IDs from the latest real user message and exact, unique
// tool-call/result pairs after it. It never mutates the request and retains no
// text, tool input, tool result, path or content digest.

const MAX_INVENTORY_PAIRS = 32;
const MAX_INVENTORY_ID_BYTES = 128;

function inventoryId(value) {
  return typeof value === "string" &&
    value.length > 0 &&
    value.length <= MAX_INVENTORY_ID_BYTES
    ? value
    : null;
}

/**
 * Returns a bounded per-request inventory of host-proven IDs, or null when the
 * latest real user message cannot prove the current prompt binding.
 */
function recordInventory(request, turnId, revision) {
  if (
    !request ||
    typeof request !== "object" ||
    !Array.isArray(request.messages) ||
    !Number.isSafeInteger(revision) ||
    revision < 0
  ) {
    return null;
  }
  const expectedTurn = inventoryId(turnId);
  if (!expectedTurn) return null;
  let latestUser = -1;
  for (let i = 0; i < request.messages.length; i++) {
    const message = request.messages[i];
    if (!message || typeof message !== "object" || Array.isArray(message)) {
      return null;
    }
    if (message.role !== "user") continue;
    if (!inventoryId(message.id)) return null;
    latestUser = i;
  }
  if (latestUser < 0 || request.messages[latestUser].id !== expectedTurn) {
    return null;
  }
  const calls = new Map();
  const results = new Map();
  let complete = true;
  for (let i = latestUser + 1; i < request.messages.length; i++) {
    const message = request.messages[i];
    if (!Array.isArray(message.content)) {
      complete = false;
      continue;
    }
    for (const part of message.content) {
      if (!part || typeof part !== "object" || Array.isArray(part)) {
        complete = false;
        continue;
      }
      if (part.type !== "tool-call" && part.type !== "tool-result") continue;
      const id = inventoryId(part.id);
      const name =
        typeof part.name === "string" && part.name.length > 0
          ? part.name
          : null;
      if (!id || !name) {
        complete = false;
        continue;
      }
      const table = part.type === "tool-call" ? calls : results;
      const seen = table.get(id);
      if (seen === undefined) {
        if (table.size >= MAX_INVENTORY_PAIRS) {
          complete = false;
          continue;
        }
        table.set(id, { name, count: 1 });
      } else {
        seen.count += 1;
        if (seen.name !== name) complete = false;
        complete = false;
      }
    }
  }
  const toolPairIds = [];
  for (const [id, call] of calls) {
    const result = results.get(id);
    if (
      call.count === 1 &&
      result &&
      result.count === 1 &&
      call.name === result.name
    ) {
      toolPairIds.push(id);
    }
  }
  if (toolPairIds.length !== calls.size || toolPairIds.length !== results.size) {
    complete = false;
  }
  return {
    userId: expectedTurn,
    revision,
    toolPairIds,
    complete,
  };
}
