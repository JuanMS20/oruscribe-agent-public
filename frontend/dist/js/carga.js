// Carga de datos, reintentos y salida controlada de la aplicación.
import { T } from "./i18n.js";
import { $, showEl, toast } from "./dom.js";
import { api, REFRESH_TIMEOUT_MS, LOAD_RETRY_MS, LOAD_RETRY_MAX_MS, paginaDe } from "./api.js";
import { S, R, fotoDe, saveSnapshot, pintarDiferido } from "./state.js";
import { clasificarCarga, esEstadoSesionTerminada } from "./estados.mjs";
import { render } from "./navegacion.js";
import { loadAgent } from "./views/agent.js";
import {
  renderMe, loadGoals, loadPeriods, loadActivity, loadTeam, loadDecisions, loadTrack,
} from "./views/work.js";
import { sesionTerminada } from "./sesion.js";

let loadRetryTimer = null, loadRetryDelay = LOAD_RETRY_MS, refreshInFlight = null, quitting = false;
let meTimer = null;
let ultimoMeFoco = 0;

// Un foco no puede iniciar una cadena nueva de reintentos: con la foto ya
// visible no hace falta, y con la foto ausente basta una cadena a la vez.
window.addEventListener("focus", () => {
  if (!S.me || fotoDe(S.me)) return;
  const ahora = Date.now();
  if (ahora - ultimoMeFoco < 60000) return;
  ultimoMeFoco = ahora;
  programarRefreshMe(0, 0);
});

export function programarRefreshMe(attempt, espera) {
  if (meTimer !== null) clearTimeout(meTimer);
  meTimer = setTimeout(() => { meTimer = null; refreshMe(attempt); }, espera);
}

export function cancelarReintentosMe() {
  ++R.meGeneracion;
  if (meTimer !== null) { clearTimeout(meTimer); meTimer = null; }
}

async function refreshMe(attempt) {
  const generacion = R.meGeneracion;
  const st = await api("/api/state").catch(() => null);
  if (generacion !== R.meGeneracion) return;
  if (!st) {
    // Un error de red no corta la cadena de golpe: un fallo aislado en el
    // arranque dejaría las iniciales para siempre si no hay foco ni refresco.
    if (attempt < 1) programarRefreshMe(attempt + 1, 1500);
    return;
  }
  if (st.status !== "ready" || !st.me) return;
  S.me = st.me;
  renderMe();
  if (!fotoDe(st.me) && attempt < 1) programarRefreshMe(attempt + 1, 1500);
}

// Los fallos de carga dejan los datos que ya había en pantalla: la ventana
// muestra lo último que llegó. Sin un aviso por cada ruta (es ruido), un aviso
// único y calmo con reintentar marca que el fallo no es datos viejos.
export async function refreshAll(estadoPrevio) {
  if (quitting) return;
  const generacion = R.meGeneracion;
  if (refreshInFlight && refreshInFlight.generacion === generacion) return refreshInFlight.promesa;
  const promesa = refreshAllNow(generacion, estadoPrevio);
  refreshInFlight = { generacion, promesa };
  try {
    return await promesa;
  } finally {
    if (refreshInFlight && refreshInFlight.promesa === promesa) refreshInFlight = null;
  }
}

const LOAD_RETRY_429_MS = 60000;

async function refreshAllNow(generacion, estadoPrevio) {
  const quick = [
    api("/api/tasks", { timeout: REFRESH_TIMEOUT_MS }),
    api("/api/rooms", { timeout: REFRESH_TIMEOUT_MS }),
    api("/api/alerts", { timeout: REFRESH_TIMEOUT_MS }),
    api("/api/mentions", { timeout: REFRESH_TIMEOUT_MS }),
    // El arranque ya leyó /api/state para decidir qué pantalla abrir: la misma
    // respuesta sirve aquí y se evita un segundo viaje idéntico.
    estadoPrevio ? Promise.resolve(estadoPrevio) : api("/api/state", { timeout: REFRESH_TIMEOUT_MS })
  ];
  let rateLimited = null;
  const [tasks, rooms, alerts, mentions, state] = await Promise.all(
    quick.map((p) => p.catch((err) => {
      if (err && err.status === 429 && !rateLimited) rateLimited = err;
      return null;
    }))
  );
  if (generacion !== R.meGeneracion) return;
  const llegaron = [tasks, rooms, alerts, mentions, state].filter(Boolean).length;
  const outcome = clasificarCarga({ state, llegaron, total: quick.length, rateLimited });
  if (outcome === "session") {
    sesionTerminada((state && state.error) || "");
    return;
  } else if (rateLimited) {
    // Límite de llamadas a Oruscribe alcanzado: pausamos el refresco al menos
    // 60 s en lugar de martillar cada 4 s y omitimos las cargas secundarias.
    R.loadWasOffline = true;
    paintLoadBanner("ratelimit");
    toast(rateLimited.message || T("load.rateLimited"));
    scheduleLoadRetry(LOAD_RETRY_429_MS);
  } else if (outcome === "reconnecting") {
    R.loadWasOffline = true;
    paintLoadBanner("reconnecting", (state && state.error) || "", true);
    scheduleLoadRetry();
  } else if (llegaron < quick.length) {
    R.loadWasOffline = true;
    paintLoadBanner("reconnecting");
    scheduleLoadRetry();
  } else {
    const recovered = R.loadWasOffline;
    R.loadWasOffline = false;
    clearLoadRetry();
    paintLoadBanner("off");
    if (recovered) toast(T("load.restored"));
  }
  // La foto y el perfil llegan después del arranque: sin esta relectura la
  // barra lateral se queda con las iniciales toda la sesión.
  if (state && state.status === "ready" && state.me) {
    S.me = state.me;
    if (!fotoDe(state.me) && !rateLimited) programarRefreshMe(0, 1200);
  }
  if (tasks) {
    S.tasks = tasks.tasks || [];
    S.tasksPage = paginaDe(tasks);
    // Los arrays recién leídos mandan sobre las cifras del último `counts`.
    S.liveOpen = null;
  }
  if (rooms) {
    S.rooms = rooms.rooms || [];
    S.roomsPage = paginaDe(rooms);
    S.liveChat = null;
  }
  if (alerts) { S.alerts = alerts.alerts || []; S.alertsPage = paginaDe(alerts); }
  if (mentions) { S.mentions = mentions.mentions || []; S.mentionsPage = paginaDe(mentions); }
  // Sin una sola lectura no hay datos: se queda el esqueleto y el aviso de
  // reconexión, no un panel vacío que parece «nada pendiente».
  if (llegaron) S.loaded = true;
  saveSnapshot();
  // Un solo repintado al final del lote: los loaders de abajo también marcan el
  // suyo y el navegador los junta en el mismo cuadro.
  pintarDiferido(render);
  if (rateLimited) return;
  loadGoals(false);
  loadPeriods(false);
  loadActivity(false);
  loadTeam(false);
  loadDecisions(false);
  loadAgent();
  if (S.view === "track") loadTrack(false);
}

let loadBannerDetail = "";
let loadBannerLogin = false;

export function paintLoadBanner(state, detalle, conLogin) {
  R.loadBannerState = state;
  loadBannerDetail = typeof detalle === "string" ? detalle : "";
  loadBannerLogin = !!conLogin;
  pintarLoadBanner(state);
}

export function repintarLoadBanner() {
  pintarLoadBanner(R.loadBannerState);
}

function pintarLoadBanner(state) {
  const el = $("#load-banner");
  if (!el) return;
  el.classList.toggle("on", state !== "off");
  const login = el.querySelector("[data-load-login]");
  if (login) {
    login.textContent = T("load.login");
    showEl(login, state !== "off" && loadBannerLogin);
  }
  if (state === "off") return;
  const text = $("#load-banner-text");
  const key = state === "quitting"
    ? "load.quitting"
    : state === "ratelimit"
      ? "load.rateLimited"
      : state === "session"
        ? "load.session"
        : "load.reconnecting";
  if (text) {
    text.textContent = loadBannerDetail && (state === "session" || state === "reconnecting")
      ? T(key) + " " + loadBannerDetail
      : T(key);
  }
  const retry = el.querySelector("[data-load-retry]");
  if (retry) {
    retry.textContent = T(state === "session" ? "load.login" : "load.retryNow");
    retry.disabled = state === "quitting";
  }
  const quit = el.querySelector("[data-quit]");
  if (quit) quit.disabled = state === "quitting";
}

function scheduleLoadRetry(minDelay = 0) {
  if (loadRetryTimer || quitting) return;
  const delay = Math.max(loadRetryDelay, minDelay);
  loadRetryTimer = setTimeout(probeLoad, delay);
  loadRetryDelay = Math.min(Math.max(loadRetryDelay * 2, minDelay), Math.max(LOAD_RETRY_MAX_MS, minDelay));
}

export function clearLoadRetry() {
  clearTimeout(loadRetryTimer);
  loadRetryTimer = null;
  loadRetryDelay = LOAD_RETRY_MS;
}

async function probeLoad() {
  loadRetryTimer = null;
  if (quitting) return;
  const st = await api("/api/state", { timeout: REFRESH_TIMEOUT_MS }).catch(() => null);
  if (st && st.status === "ready") await refreshAll();
  else if (st && esEstadoSesionTerminada(st.status)) sesionTerminada(st.error || "");
  else scheduleLoadRetry();
}

export async function quitApp() {
  if (quitting) return;
  quitting = true;
  clearLoadRetry();
  paintLoadBanner("quitting");
  try {
    await api("/api/quit", { method: "POST", body: "{}", timeout: 5000 });
  } catch {
    quitting = false;
    paintLoadBanner(R.loadWasOffline ? "reconnecting" : "off");
    toast(T("load.quitFail"));
    if (R.loadWasOffline) scheduleLoadRetry();
    return;
  }
  setTimeout(() => {
    if (!quitting) return;
    quitting = false;
    paintLoadBanner(R.loadWasOffline ? "reconnecting" : "off");
    toast(T("load.quitFail"));
    if (R.loadWasOffline) scheduleLoadRetry();
  }, 6000);
}
