import test from "node:test";
import assert from "node:assert/strict";

const elements = new Map();

function element(key) {
  if (elements.has(key)) return elements.get(key);
  const value = {
    id: key.startsWith("#") ? key.slice(1) : "",
    value: "",
    textContent: "",
    innerHTML: "",
    files: [],
    checked: false,
    disabled: false,
    style: {},
    dataset: {},
    classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
    addEventListener() {},
    removeEventListener() {},
    setAttribute() {},
    getAttribute() { return null; },
    removeAttribute() {},
    appendChild() {},
    remove() {},
    focus() {},
    select() {},
    closest() { return null; },
    matches() { return false; },
    querySelector() { return element(`${key} >> child`); },
    querySelectorAll() { return []; },
    setSelectionRange() {},
    showModal() {},
    close() {},
    getContext() { return {}; },
  };
  elements.set(key, value);
  return value;
}

globalThis.document = {
  querySelector: element,
  querySelectorAll() { return []; },
  getElementById(id) { return element(`#${id}`); },
  createElement() { return element("created"); },
  addEventListener() {},
  removeEventListener() {},
  body: element("body"),
  documentElement: element("html"),
};

globalThis.window = {
  addEventListener() {},
  removeEventListener() {},
  matchMedia() { return { matches: false, addEventListener() {}, removeEventListener() {} }; },
  location: { href: "http://127.0.0.1/", origin: "http://127.0.0.1" },
  open() {},
  setTimeout() { return 0; },
  clearTimeout() {},
  setInterval() { return 0; },
  clearInterval() {},
};

globalThis.localStorage = {
  getItem() { return null; },
  setItem() {},
  removeItem() {},
};
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: { userAgent: "node-test", platform: "Win32", clipboard: { writeText: async () => {} } },
});
globalThis.location = globalThis.window.location;
globalThis.setTimeout = globalThis.window.setTimeout;
globalThis.clearTimeout = globalThis.window.clearTimeout;
globalThis.setInterval = globalThis.window.setInterval;
globalThis.clearInterval = globalThis.window.clearInterval;
globalThis.fetch = async () => ({ ok: true, json: async () => ({}) });
globalThis.FormData = class { append() {} };
globalThis.Image = class {};

test("el cableado de avances enlaza la función que importa", async () => {
  const url = new URL("../dist/js/wiring-general.js", import.meta.url).href;
  const { wireGeneral } = await import(url);
  wireGeneral();
  await assert.doesNotReject(() => element("#adv-upload").onclick());
});

test("sin carpetas ni modo válido la vista no promete acceso local ni autonomía", async () => {
  const { renderAgent } = await import(new URL("../dist/js/views/agent.js", import.meta.url).href);
  const { S } = await import(new URL("../dist/js/state.js", import.meta.url).href);
  S.agentFormReady = true;
  S.agentEdit = false;
  S.convs = [];
  S.agentDocs = [];
  S.agentImages = [];
  S.agent = {
    configured: true,
    needs_login: false,
    kind: "openai",
    model: "modelo",
    folders: [],
    programs: [],
    running: false,
    messages: [],
    steps: [],
    approvals: [],
    draft: "",
    conv_id: "",
    tokens_in: 0,
    tokens_out: 0,
    wake_enabled: false,
    wake_log: [],
    last_error: "",
  };
  element("#agent-kind").value = "openai";
  element("#agent-provider").value = "openrouter";

  renderAgent();

  assert.equal(element("#agent-mode-quick").value, "ask");
  assert.equal(element("#agent-cwd-pill").textContent, "Sin carpeta local");
});
