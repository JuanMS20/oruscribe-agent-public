// Arranque, idioma, pantallas y ciclo de vida de la sesión.
import { T, getLang, setLang } from "./i18n.js";
import { $, $$ } from "./dom.js";
import { api } from "./api.js";
import { S, R, loadSnapshot, clearSnapshot } from "./state.js";
import { esEstadoSesionTerminada } from "./estados.mjs";
import { render } from "./navegacion.js";
import { startLive, stopLive } from "./eventos.js";
import { paintConn } from "./timbre.js";
import { setTheme } from "./ui.js";
import {
  refreshAll, cancelarReintentosMe, clearLoadRetry, paintLoadBanner, repintarLoadBanner,
} from "./carga.js";
import { openRoom, startChatPoll, stopChatPoll, setReplyBar } from "./views/team.js";
import { renderOrgSelector } from "./views/work.js";
import {
  showLoginUrl, pollLogin, loadSettings, maybeAskAutostart, maybeAutoUpdate,
  paintUpdateBanner, loadSetup,
} from "./views/settings.js";

export function applyLang(lang) {
  setLang(lang);
  localStorage.setItem("lang", getLang());
  document.documentElement.lang = getLang();
  $$("[data-i18n]").forEach((el) => { el.textContent = T(el.dataset.i18n); });
  $$("[data-t-placeholder]").forEach((el) => { el.placeholder = T(el.dataset.tPlaceholder); });
  $$("[data-t-title]").forEach((el) => { el.title = T(el.dataset.tTitle); });
  // El aria-label se reescribe siempre: si solo se pone la primera vez, el
  // control queda en el idioma del arranque aunque la persona cambie de idioma.
  $$("[data-t-aria]").forEach((el) => { el.setAttribute("aria-label", T(el.dataset.tAria)); });
  $$("[data-lang]").forEach((b) => b.classList.toggle("on", b.dataset.lang === getLang()));
  // El título de cada sección explica en una línea qué hace; así el menú no
  // depende de que alguien adivine qué significa "Cerebro" o "Resumen".
  const subOf = { panel: "sub.panel", today: "sub.panel", agent: "sub.agent", track: "sub.track", brain: "sub.brain", team: "sub.team", bell: "sub.alerts", capture: "sub.capture", mentions: "sub.mentions", tasks: "sub.tasks", goals: "sub.goals", people: "sub.people", notes: "sub.notes" };
  $$("[data-view]").forEach((b) => {
    const k = subOf[b.dataset.view];
    if (!k) return;
    const navKeyOf = { bell: "nav.alerts", team: "nav.chat" };
    const label = (b.querySelector("span") || {}).textContent || T(navKeyOf[b.dataset.view] || "nav." + b.dataset.view);
    b.title = label + " · " + T(k);
    b.setAttribute("aria-label", b.title);
  });
  render();
  repintarLoadBanner();
  paintUpdateBanner(R.updateInfo);
}

export function showScreen(name) {
  $$(".screen").forEach((s) => s.classList.toggle("on", s.dataset.screen === name));
  // El aviso de versión nueva no espera a que alguien entre: la bienvenida y el
  // login lo comprueban igual. La guarda de una vez por ejecución lo hace gratis.
  maybeAutoUpdate();
}

export async function boot() {
  applyLang(localStorage.getItem("lang") || "es");
  setTheme(localStorage.getItem("theme") || "auto");
  // Antes de saber si hay sesión: la bienvenida también avisa de una versión
  // nueva, y sin ajustes cargados manda el valor por defecto (encendido).
  maybeAutoUpdate();
  try { S.myContext = JSON.parse(localStorage.getItem("myFocus") || "null"); } catch { S.myContext = null; }
  let st = null;
  try { st = await api("/api/state"); } catch { st = null; }
  if (st && st.status === "ready") { S.me = st.me; enterApp(); return; }
  if (st && st.status === "connecting" && !st.flow) { pollRestore(); return; }
  if (st && st.status === "connecting") {
    showScreen("login");
    R.loginUrl = st.login_url || "";
    showLoginUrl(R.loginUrl);
    pollLogin(R.loginUrl);
    hideIntro();
    return;
  }
  if (esEstadoSesionTerminada(st && st.status)) {
    showScreen("welcome");
    let hubo = false;
    try { hubo = localStorage.getItem("huboSesion") === "1"; } catch { hubo = false; }
    if (st.error || hubo) noteError(st.error || T("session.ended"));
    hideIntro();
    return;
  }
  showScreen("welcome");
  hideIntro();
}

// La entrada se va cuando la pantalla ya tiene datos, no a ciegas: así nadie
// ve el armazón con guiones ni un salto de la bienvenida a la app.
const introAt = Date.now();
function hideIntro() {
  // Movimiento reducido: sin animación de salida ni espera de fade, el
  // splash se va de una. El CSS ya congela las transiciones; estos son los
  // temporizadores JS que las rodean.
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const left = reduce ? 0 : Math.max(0, 1200 - (Date.now() - introAt));
  setTimeout(() => {
    const i = $("#intro");
    if (!i) return;
    if (reduce) { i.classList.add("hide"); return; }
    i.classList.add("out");
    setTimeout(() => i.classList.add("hide"), 260);
  }, left);
}

// A session that is still opening on a cold start: the splash stays until the
// server answers, so a slow network never looks like a logout. If the session
// never reaches a terminal state, the splash must not wait forever: after
// POLL_RESTORE_MS the poll stops with a visible error and the person can retry.
const POLL_RESTORE_MS = 90000;

function fallarRestauracion() {
  clearInterval(R.pollTimer);
  showScreen("welcome");
  noteError(T("welcome.restoreTimeout"));
  hideIntro();
}

function pollRestore() {
  clearInterval(R.pollTimer);
  const comienzo = Date.now();
  R.pollTimer = setInterval(async () => {
    let st = null;
    try { st = await api("/api/auth/state"); } catch {
      if (Date.now() - comienzo > POLL_RESTORE_MS) fallarRestauracion();
      return;
    }
    if (st.status === "ready") {
      clearInterval(R.pollTimer);
      S.me = st.me;
      enterApp();
    } else if (st.status === "failed" || st.status === "logged_out") {
      // Con un reintento en curso la sesión sigue en disco: el sondeo no se apaga
      // y entra solo cuando la red vuelve.
      if (st.status === "logged_out" || !st.retrying) clearInterval(R.pollTimer);
      showScreen("welcome");
      noteError(st.error || "");
      hideIntro();
    } else if (Date.now() - comienzo > POLL_RESTORE_MS) {
      fallarRestauracion();
    }
  }, 700);
}

export function noteError(msg) {
  const el = $("#welcome-error");
  if (!el) return;
  el.textContent = msg || "";
  el.style.display = msg ? "block" : "none";
}

export async function enterApp() {
  R.connOn = true;
  try { localStorage.setItem("huboSesion", "1"); } catch { /* sin almacenamiento: no se recuerda */ }
  loadSnapshot();
  render();
  showScreen("app");
  hideIntro();
  startLive();
  startChatPoll();
  await loadSetup();
  await loadSettings();
  maybeAskAutostart();
  maybeAutoUpdate();
  await refreshAll();
  // Al arrancar no hay sala abierta y refreshAll solo pide listas: el panel de
  // mensajes se queda con el estado vacío hasta que la persona hace clic. Abrir
  // la primera deja el chat lleno desde el inicio, sin marcarla como leída para
  // no perder los contadores que la persona todavía no vio.
  if (!S.room && S.rooms.length) await openRoom(S.rooms[0].room_id, false);
}

export function limpiarSesionLocal() {
  stopLive();
  stopChatPoll();
  clearLoadRetry();
  cancelarReintentosMe();
  R.loadWasOffline = false;
  paintLoadBanner("off");
  if (S.agentSpeak) {
    S.agentSpeak.pause();
    try { URL.revokeObjectURL(S.agentSpeak.src); } catch { /* ya no existe */ }
    S.agentSpeak = null;
  }
  if (S.agentMic) S.agentMic.parar();
  clearSnapshot();
  try { localStorage.removeItem("myFocus"); } catch { /* nada que borrar */ }
  S.me = null; S.loaded = false; S.tasks = []; S.rooms = []; S.alerts = []; S.goals = []; S.mentions = []; S.notes = []; R.curNote = null; S.messages.clear(); S.msgSig.clear(); S.liveOpen = null; S.liveChat = null;
  S.room = null; S.activity = null; S.decisions = null; S.teams = null; S.periods = null; S.trackTasks = null;
  S.digest = null; S.capture = { folder: "", since: "", scanning: false, checked: {} }; S.myContext = null;
  R.goalsAt = 0; S.activityAt = 0; S.decisionsAt = 0; S.teamsAt = 0; S.trackAt = 0; S.periodsAt = 0;
  R.replyTarget = null; setReplyBar(false);
  S.agent = null; S.convs = null; S.agentLogHtml = ""; S.agentFolders = []; S.agentDocs = []; S.agentImages = []; S.agentEdit = false; S.agentSetupShown = false; S.agentFormReady = false; S.agentSince = 0; S.agentOpen = new Set(); S.settings = null;
  S.view = "panel"; S.track = { tab: "kanban", status: "", q: "", member: "", from: "", to: "" };
  S.alertFilter = "all"; S.taskFilter = "open"; S.taskQuery = ""; S.goalDetail = null; S.decisionQuery = ""; S.mentionFilter = "all"; S.periodFilter = "";
  $$(".view").forEach((v) => v.classList.toggle("on", v.id === "v-panel"));
  $$(".side [data-view]").forEach((b) => b.classList.toggle("on", b.dataset.view === "panel"));
  $("#settings").classList.remove("on");
  renderOrgSelector();
}

export function sesionTerminada(mensaje) {
  clearInterval(R.pollTimer);
  R.connOn = false;
  paintConn(false);
  limpiarSesionLocal();
  showScreen("welcome");
  noteError(T("session.ended") + (mensaje ? " " + mensaje : ""));
}
