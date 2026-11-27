// Eventos en vivo del timbre y las lecturas dirigidas que evitan sondeos agresivos.
import { T } from "./i18n.js";
import { toast } from "./dom.js";
import { api, paginaDe } from "./api.js";
import { S } from "./state.js";
import { cargarMensajes, msgSignature, renderMessages } from "./views/team.js";
import { paintBadges, renderAlerts, renderMentions } from "./views/work.js";
import { paintConn } from "./timbre.js";

// El timbre ya trae las cifras de tareas y chat (`counts`). Los avisos se
// muestran al instante y el badge se pinta con esas cifras: no hace falta un
// refresco completo por cada uno. Las demás listas se cargan al abrir su vista
// o con una acción de la persona. Así un equipo activo no convierte el timbre
// en sondeo de la API ni gasta la cuota del plan.
const EVENTOS_DE_CHAT = new Set(["chat_message", "chat_mention", "message", "mention"]);
const EVENTOS_DE_ALERTA = new Set(["alert"]);
const EVENTOS_DE_MENCION = new Set(["mention", "chat_mention"]);
let chatLiveTimer = null;
let listsLiveTimer = null;

function applyLiveEvent(e) {
  if (e.kind === "counts") {
    if (typeof e.open === "number") S.liveOpen = e.open;
    if (typeof e.chat === "number") S.liveChat = e.chat;
    paintBadges();
    return;
  }
  if (document.hidden) return;
  if (EVENTOS_DE_CHAT.has(e.kind) && S.view === "team" && S.room) scheduleChatLive();
  if (EVENTOS_DE_ALERTA.has(e.kind) || EVENTOS_DE_MENCION.has(e.kind)) scheduleListsLive();
}

// Alerta y mención son listas cortas: una lectura dirigida mantiene el badge
// al día. El tope de 15 s aplana la ráfaga, igual que el chat abierto.
function scheduleListsLive() {
  if (listsLiveTimer) return;
  listsLiveTimer = setTimeout(async () => {
    listsLiveTimer = null;
    if (document.hidden) return;
    const [alerts, mentions] = await Promise.all([
      api("/api/alerts").catch(() => null),
      api("/api/mentions").catch(() => null),
    ]);
    if (alerts) { S.alerts = alerts.alerts || []; S.alertsPage = paginaDe(alerts); }
    if (mentions) { S.mentions = mentions.mentions || []; S.mentionsPage = paginaDe(mentions); }
    paintBadges();
    if (S.view === "bell") renderAlerts();
    else if (S.view === "mentions") renderMentions();
  }, 15000);
}

function scheduleChatLive() {
  if (chatLiveTimer) return;
  chatLiveTimer = setTimeout(async () => {
    chatLiveTimer = null;
    if (document.hidden || S.view !== "team" || !S.room) return;
    const sala = S.room;
    const list = await cargarMensajes(sala).catch(() => null);
    if (!list || S.room !== sala) return;
    const sig = msgSignature(list);
    if (sig === S.msgSig.get(sala)) return;
    S.msgSig.set(sala, sig);
    S.messages.set(sala, list);
    renderMessages();
  }, 15000);
}

// One request at a time, parked on the server until something happens. A plain
// request instead of a stream because the window hands pages whole responses.
let liveOn = false, liveControl = null, liveGeneracion = 0;

async function liveLoop(generacion, control) {
  while (liveOn && generacion === liveGeneracion) {
    let e = null;
    try {
      e = await api("/api/events", { signal: control.signal });
      if (generacion !== liveGeneracion) return;
      paintConn(true);
    } catch {
      if (generacion !== liveGeneracion) return;
      paintConn(false);
      await new Promise((r) => setTimeout(r, 3000));
      continue;
    }
    if (!e || e.kind === "silencio") continue;
    const text = T("live." + e.kind);
    if (text !== "live." + e.kind) toast(text);
    applyLiveEvent(e);
  }
}

export function startLive() {
  if (liveOn) return;
  liveOn = true;
  const generacion = ++liveGeneracion;
  liveControl = new AbortController();
  liveLoop(generacion, liveControl);
}

export function stopLive() {
  liveOn = false;
  ++liveGeneracion;
  if (liveControl) { liveControl.abort(); liveControl = null; }
  if (chatLiveTimer) { clearTimeout(chatLiveTimer); chatLiveTimer = null; }
  if (listsLiveTimer) { clearTimeout(listsLiveTimer); listsLiveTimer = null; }
}
