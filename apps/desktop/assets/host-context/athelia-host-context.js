// App-owned managed-sidecar host-context plugin (Athelia Code).
//
// Loaded only from the desktop's own app-data plugin directory through the managed sidecar's
// OPENCODE_CONFIG_CONTENT `plugins` array. Adds one short, bounded, additive system part that
// identifies Athelia Code as the host application (built on the OpenCode foundation) and states
// the actual selected model from the current request. It never edits existing prompt text,
// tools, skills, safety instructions, user config, or standalone OpenCode configuration.
const MARKER = "# Host application (Athelia Code)";
const MAX_PROVIDER = 64;
const MAX_MODEL = 128;

function clean(value, max) {
  if (typeof value !== "string") return "";
  let out = "";
  for (const ch of value.trim()) {
    if (out.length >= max) break;
    const code = ch.codePointAt(0);
    if (code < 0x20 || code === 0x7f) continue;
    out += /[A-Za-z0-9._:/#-]/.test(ch) ? ch : "_";
  }
  return out;
}

function modelRef(model) {
  const provider = clean(model && model.providerID, MAX_PROVIDER);
  const id = clean(model && model.id, MAX_MODEL);
  if (provider && id) return `${provider}/${id}`;
  return id || provider || "";
}

function alreadyPresent(system) {
  for (const part of system) {
    if (
      part &&
      part.type === "text" &&
      typeof part.text === "string" &&
      part.text.includes(MARKER)
    ) {
      return true;
    }
  }
  return false;
}

export default {
  id: "athelia.host-context",
  async setup(ctx) {
    if (!ctx || !ctx.session || typeof ctx.session.hook !== "function") return;
    await ctx.session.hook("context", (event) => {
      if (!event || typeof event !== "object" || !Array.isArray(event.system)) return;
      if (alreadyPresent(event.system)) return;
      const ref = modelRef(event.model);
      const model = ref ? ` (${ref})` : " stated in this request";
      const text =
        `${MARKER}\nYou are running inside Athelia Code, the desktop coding app built on OpenCode. ` +
        `When asked what you are or what app you are running in, identify Athelia Code as the host ` +
        `application, mention that Athelia Code is built on the OpenCode foundation, and state the ` +
        `selected model${model}. Only the tools and skills listed in this request are available; ` +
        `do not claim tools or capabilities that are not listed.`;
      event.system.push({ type: "text", text });
    });
  },
};
