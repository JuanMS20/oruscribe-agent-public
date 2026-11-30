// Regresión del rendimiento del chat y del sondeo del agente.
// Comportamiento esperado tras la optimización:
// - Un refresco/evento del chat pide UNA página y fusiona con lo ya cargado.
//   El historial completo (las 20 páginas) se baja solo al abrir la sala.
// - renderMessages pinta como máximo 200 mensajes y ofrece «ver anteriores»,
//   pero las citas se resuelven contra el historial completo en memoria.
// - loadAgent no sondea con la pestaña oculta.
import test from "node:test";
import assert from "node:assert/strict";

const elements = new Map();
function fakeEl() {
  return {
    value: "", textContent: "", innerHTML: "", disabled: false, style: {}, dataset: {},
    scrollHeight: 0, scrollTop: 0, clientHeight: 0,
    classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
    addEventListener() {}, removeEventListener() {}, dispatchEvent() {}, focus() {}, setAttribute() {},
    removeAttribute() {}, querySelector() { return fakeEl(); }, querySelectorAll() { return []; },
    select() {}, setSelectionRange() {}, appendChild() {}, closest() { return null; }, matches() { return false; },
  };
}
function element(sel) {
  if (!elements.has(sel)) elements.set(sel, fakeEl());
  return elements.get(sel);
}
globalThis.document = {
  hidden: false,
  documentElement: fakeEl(), body: fakeEl(),
  querySelector: element,
  querySelectorAll() { return []; },
  getElementById(id) { return element("#" + id); },
  createElement() { return fakeEl(); },
  addEventListener() {},
};
globalThis.window = {
  addEventListener() {}, matchMedia() { return { matches: false }; },
  location: { href: "http://127.0.0.1/", origin: "http://127.0.0.1" }, open() {},
};
globalThis.location = globalThis.window.location;
globalThis.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
Object.defineProperty(globalThis, "navigator", { configurable: true, value: { userAgent: "node-test", platform: "Win32" } });
globalThis.FormData = class { append() {} };
globalThis.Image = class {};

const { S } = await import("../dist/js/state.js");
// settings.js programa su relectura de actualizaciones cada 30 min al
// importarse; se captura y se apaga para que la prueba termine (mismo recurso
// que usa concurrencia.test.mjs).
const setIntervalReal = globalThis.setInterval;
const intervalosDeModulo = [];
globalThis.setInterval = (...args) => { const id = setIntervalReal(...args); intervalosDeModulo.push(id); return id; };
const { cargarMensajes, renderMessages, mostrarMensajesAnteriores } = await import("../dist/js/views/team.js");
globalThis.setInterval = setIntervalReal;
for (const id of intervalosDeModulo) clearInterval(id);

const json = (data) => ({ ok: true, status: 200, text: async () => JSON.stringify(data) });
const mensaje = (n, extra = {}) => ({
  id: "m" + n, body: "Mensaje " + n, created_at: new Date(Date.UTC(2026, 0, 1, 0, 0, n)).toISOString(),
  author: { id: "u1", name: "Ana" }, attachments: [], reactions: [], ...extra,
});

function servidorDeMensajes(total, page) {
  const todas = Array.from({ length: total }, (_, i) => mensaje(i + 1));
  let llamadas = 0;
  globalThis.fetch = async (url) => {
    const u = String(url);
    if (!u.startsWith("/api/messages")) throw new Error("ruta inesperada: " + u);
    llamadas += 1;
    const offset = Number(new URL(u, "http://x").searchParams.get("offset") || 0);
    const fin = total - offset;
    const ini = Math.max(0, fin - page);
    return json({ messages: todas.slice(ini, fin), has_more: ini > 0, next_offset: ini > 0 ? offset + page : 0 });
  };
  return () => llamadas;
}

test("un refresco pide solo la última página y conserva el historial ya cargado", async () => {
  S.messages.clear();
  S.msgsIncompletos.clear();
  S.messages.set("sala", [mensaje(1), mensaje(2), mensaje(3)]);
  const llamadas = servidorDeMensajes(5, 2);

  const lista = await cargarMensajes("sala");

  assert.equal(llamadas(), 1);
  assert.deepEqual(lista.map((m) => m.id), ["m1", "m2", "m3", "m4", "m5"]);
  assert.equal(S.msgsIncompletos.has("sala"), false);
});

test("abrir la sala sí baja el historial completo página a página", async () => {
  S.messages.clear();
  S.msgsIncompletos.clear();
  const llamadas = servidorDeMensajes(6, 2);

  const lista = await cargarMensajes("sala", true);

  assert.equal(llamadas(), 3);
  assert.deepEqual(lista.map((m) => m.id), ["m1", "m2", "m3", "m4", "m5", "m6"]);
  assert.equal(S.msgsIncompletos.has("sala"), false);
});

test("una primera lectura parcial avisa que faltan los mensajes viejos", async () => {
  S.messages.clear();
  S.msgsIncompletos.clear();
  servidorDeMensajes(5, 2);

  const lista = await cargarMensajes("sala");

  assert.equal(lista.length, 2);
  assert.equal(S.msgsIncompletos.has("sala"), true);
});

test("renderMessages pinta 200 mensajes, conserva citas del historial y ofrece ver anteriores", async () => {
  const historial = Array.from({ length: 300 }, (_, i) => mensaje(i + 1, i + 1 === 299 ? { reply_to_id: "m2" } : {}));
  S.messages.clear();
  S.messages.set("sala", historial);
  S.room = "sala";

  renderMessages();
  const primero = element("#room-msgs").innerHTML;
  assert.equal((primero.match(/class="rm/g) || []).length, 200);
  assert.match(primero, /data-msgs-mas="1"/);
  // La cita apunta a un mensaje fuera del tramo visible: se resuelve igual
  // porque el mapa se arma con el historial completo, no con lo pintado.
  assert.match(primero, /class="q"/);

  mostrarMensajesAnteriores("sala");
  const segundo = element("#room-msgs").innerHTML;
  assert.equal((segundo.match(/class="rm/g) || []).length, 300);
  assert.doesNotMatch(segundo, /data-msgs-mas="1"/);
});

test("loadAgent no sondea con la pestaña oculta", async () => {
  const { loadAgent } = await import("../dist/js/views/agent.js");
  let peticiones = 0;
  globalThis.fetch = async () => { peticiones += 1; return json({}); };
  const ocultoOriginal = globalThis.document.hidden;
  try {
    globalThis.document.hidden = true;
    await loadAgent();
    assert.equal(peticiones, 0);
  } finally {
    globalThis.document.hidden = ocultoOriginal;
  }
});
