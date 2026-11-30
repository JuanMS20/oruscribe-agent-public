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

test("canInlinePreview respeta CSP para PDF y texto en orígenes externos", async () => {
  const { canInlinePreview } = await import(new URL("../dist/js/views/team.js", import.meta.url).href);
  assert.equal(canInlinePreview("https://abc.supabase.co/storage/v1/object/sign/a.pdf", true), true);
  assert.equal(canInlinePreview("https://abc.supabase.co/storage/v1/object/sign/a.txt", false), true);
  assert.equal(canInlinePreview("https://cdn.example.com/archivo.pdf", true), false);
  assert.equal(canInlinePreview("https://cdn.example.com/notas.txt", false), false);
  assert.equal(canInlinePreview("http://127.0.0.1/local.txt", false), true);
  assert.equal(canInlinePreview("http://127.0.0.1/local.pdf", true), false);
});

test("paintWakeLog tolera entradas sin timestamp", async () => {
  const { paintWakeLog } = await import(new URL("../dist/js/views/agent.js", import.meta.url).href);
  const { S } = await import(new URL("../dist/js/state.js", import.meta.url).href);
  S.agent = { wake_enabled: true, wake_log: [{ kind: "mention", result: "ok" }] };
  assert.doesNotThrow(() => paintWakeLog());
  assert.match(element("#agent-wake-items").innerHTML, /ok/);
});

test("pickCaptureFolder cae al diálogo manual en DOM cuando el servidor responde 400", async () => {
  const { pickCaptureFolder } = await import(new URL("../dist/js/views/captura.js", import.meta.url).href);
  const { S } = await import(new URL("../dist/js/state.js", import.meta.url).href);
  const prevFetch = globalThis.fetch;
  const prevPrompt = globalThis.window.prompt;
  let calls = 0;
  try {
    globalThis.window.prompt = () => {
      throw new Error("no debe usar window.prompt");
    };
    globalThis.fetch = async (_url, opts = {}) => {
      calls += 1;
      if (calls === 1) {
        return {
          ok: false,
          status: 400,
          statusText: "Bad Request",
          text: async () => JSON.stringify({ error: "sin selector" }),
        };
      }
      assert.equal(opts.body, JSON.stringify({ path: "/tmp/repo" }));
      return {
        ok: true,
        status: 200,
        text: async () => JSON.stringify({ path: "/tmp/repo" }),
      };
    };
    const pending = pickCaptureFolder();
    for (let i = 0; i < 6; i += 1) await Promise.resolve();
    // Simular escritura en el modal en DOM y pulsar Aceptar.
    element("#fld-path").value = "/tmp/repo";
    if (typeof element("#fld-send").onclick === "function") element("#fld-send").onclick();
    await pending;
    assert.equal(calls, 2);
    assert.equal(S.capture.folder, "/tmp/repo");
    assert.equal(element("#cap-folder").value, "/tmp/repo");
  } finally {
    globalThis.fetch = prevFetch;
    globalThis.window.prompt = prevPrompt;
  }
});

test("settings y setup muestran autostart y desinstalar en Linux instalado", async () => {
  const { loadSettings, loadSetup } = await import(new URL("../dist/js/views/settings.js", import.meta.url).href);
  const prevFetch = globalThis.fetch;
  try {
    globalThis.fetch = async (url) => {
      if (url === "/api/settings") {
        return {
          ok: true,
          status: 200,
          text: async () => JSON.stringify({
            version: "0.8.7",
            dataDir: "/home/ana/.config/Oruscribe",
            autostart: false,
            autoUpdate: true,
            telemetry: true,
            doorbell: false,
            platform: "linux",
          }),
        };
      }
      if (url === "/api/setup") {
        return {
          ok: true,
          status: 200,
          text: async () => JSON.stringify({
            installed: true,
            portable: false,
            platform: "linux",
          }),
        };
      }
      throw new Error("ruta inesperada: " + url);
    };
    const autoBtn = element("#autostart-toggle");
    autoBtn.parentElement = { style: { display: "" } };
    const uninstallRow = element("#uninstall-row");
    uninstallRow.style = { display: "none" };

    await loadSettings();
    await loadSetup();

    assert.notEqual(autoBtn.parentElement.style.display, "none");
    assert.equal(uninstallRow.style.display, "flex");
  } finally {
    globalThis.fetch = prevFetch;
  }
});

test("comprimirImagen conserva el blob hasta el tope si falta o falla createImageBitmap", async () => {
  const { comprimirImagen } = await import(new URL("../dist/js/views/agent.js", import.meta.url).href);
  const prevBitmap = globalThis.createImageBitmap;
  try {
    globalThis.createImageBitmap = undefined;
    const fake = { type: "image/png", size: 1200 * 1024 };
    const res = await comprimirImagen(fake);
    assert.equal(res.blob, fake);
    assert.equal(res.mime, "image/png");

    globalThis.createImageBitmap = async () => {
      throw new Error("decode unsupported");
    };
    const res2 = await comprimirImagen(fake);
    assert.equal(res2.blob, fake);

    await assert.rejects(() => comprimirImagen({ type: "image/png", size: 3 * 1024 * 1024 }));
  } finally {
    globalThis.createImageBitmap = prevBitmap;
  }
});

test("agentAction('addfolder') añade la carpeta que devuelve el selector compartido", async () => {
  const { agentAction } = await import(new URL("../dist/js/views/agent.js", import.meta.url).href);
  const { S } = await import(new URL("../dist/js/state.js", import.meta.url).href);
  const prevFetch = globalThis.fetch;
  const prevFolders = S.agentFolders;
  try {
    S.agentFolders = [];
    element("#agent-setup-msg").textContent = "";
    globalThis.fetch = async (url) => {
      assert.match(String(url), /\/api\/agent\/pick-folder$/);
      return {
        ok: true,
        status: 200,
        statusText: "OK",
        text: async () => JSON.stringify({ path: "C:\\repo\\demo" }),
      };
    };

    await agentAction("addfolder");

    assert.deepEqual(S.agentFolders, ["C:\\repo\\demo"]);
    assert.match(element("#agent-folders").innerHTML, /repo\\demo/);
    assert.equal(element("#agent-setup-msg").textContent, "");
  } finally {
    globalThis.fetch = prevFetch;
    S.agentFolders = prevFolders;
  }
});
