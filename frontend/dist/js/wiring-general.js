import { T } from "./i18n.js";
import { $, $$, toast, copiarTexto, reportarError } from "./dom.js";
import { api } from "./api.js";
import { S, R } from "./state.js";
import { render, setView } from "./navegacion.js";
import { applyLang, enterApp, showScreen, limpiarSesionLocal } from "./sesion.js";
import { clearLoadRetry, refreshAll, quitApp } from "./carga.js";
import { setTheme } from "./ui.js";
import { BRAIN, applyView, brainZoom, brainWheel, brainDown, brainMove, brainUp, brainSearch, brainEnter, closeBrainCard, brainFullscreen } from "./views/brain.js";
import { startTaskInAgent, closeJournalModal, undoJournalLast } from "./views/agent.js";
import { openAttachment, cargarMasSalas, openRoom, loadNotes } from "./views/team.js";
import {
  cargarMasTareas, setTaskStatus, openAdvances, closeAdvances, changeTaskStatus, taskById, goalOf,
  openTaskDetail, submitComment, submitAdvance, openGoal, renderTrack, renderAlerts, openTaskModal,
  openAlertModal, openGoalModal, openFocusModal, openPeriodModal, renderGoals,
  seleccionarOrg,
  loadGoals, loadActivity, loadTeam, loadDecisions, closeTaskModal, conBotonUnaVez,
  submitTask, closeAlertModal, submitAlert, closeGoalDetail, openDmModal, closeDmModal,
  sendDm, closeGoalModal, submitGoal, closeTaskDetail, closeFocusModal, saveFocus,
  closePeriodModal, submitPeriod, answerBlockReason, renderTasks,
} from "./views/work.js";
import { pickCaptureFolder, scanCapture, applyCapture, renderCapture } from "./views/captura.js";
import { startLogin, showLoginUrl, importarToken, settingsClosed } from "./views/settings.js";

export function wireGeneral() {
/* ---------- wiring ---------- */
$("#btn-login").onclick = startLogin;
$("#login-retry").onclick = startLogin;
// Reutiliza la URL ya recibida: llamar a /api/auth/start otra vez reemplazaría
// el flujo OAuth en curso. Reintenta abrir el navegador y mantiene el enlace
// visible para copiarlo si el sistema no abre pestañas solo.
$("#open-browser").onclick = () => {
  if (!R.loginUrl) return;
  showLoginUrl(R.loginUrl);
  try { window.open(R.loginUrl, "_blank", "noopener"); } catch { /* respaldo manual */ }
  const input = $("#login-url");
  if (input) input.select();
};
$("#copy-login-url").onclick = async () => {
  const msg = $("#login-url-msg");
  if (!R.loginUrl) return;
  try {
    await copiarTexto(R.loginUrl);
    if (msg) msg.textContent = T("login.copied");
  } catch (err) {
    reportarError("ui.clipboard", "copy-login-url failed", err && err.message);
    const input = $("#login-url");
    if (input) { input.focus(); input.select(); }
    if (msg) msg.textContent = err.message;
  }
};
$("#login-continue").onclick = () => enterApp();
// Cerebro: el lienzo es estático; estos oyentes se cuelgan una sola vez.
$("#brain-zin").onclick = () => brainZoom(1.25);
$("#brain-reset").onclick = () => { BRAIN.zoom = 1; BRAIN.panx = 0; BRAIN.pany = 0; applyView(); };
$("#brain-zout").onclick = () => brainZoom(0.8);
$("#brain-fs").onclick = brainFullscreen;
$("#brain-q").addEventListener("input", brainSearch);
$("#brain-q").addEventListener("keydown", (e) => {
  const q = $("#brain-q");
  if (e.key === "Enter") { e.preventDefault(); brainEnter(); }
  if (e.key === "Escape") { q.value = ""; brainSearch({ target: q }); q.blur(); }
});
$("#brain-svg").addEventListener("pointerdown", brainDown);
$("#brain-svg").addEventListener("pointermove", brainMove);
$("#brain-svg").addEventListener("pointerup", brainUp);
$("#brain-svg").addEventListener("wheel", brainWheel, { passive: false });
$("#tb-theme").onclick = () => {
  // Un clic siempre cambia lo que se ve: en automático manda el tema del sistema.
  const seen = document.documentElement.dataset.theme ||
    (window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
  setTheme(seen === "dark" ? "light" : "dark");
};
document.addEventListener("click", (e) => {
  const quit = e.target.closest("[data-quit]");
  if (quit) { quitApp(); return; }
  const llogin = e.target.closest("[data-load-login]");
  if (llogin) { startLogin(); return; }
  const lretry = e.target.closest("[data-load-retry]");
  if (lretry) {
    if (R.loadBannerState === "session") startLogin();
    else { clearLoadRetry(); refreshAll(); }
    return;
  }
  const nretry = e.target.closest("[data-notes-retry]");
  if (nretry) { loadNotes(); return; }
  const bclose = e.target.closest("[data-bclose]");
  if (bclose) { closeBrainCard(); return; }
  // Solo botones: el <html> también lleva data-theme, y si entra aquí se come
  // todos los clics de la app en cuanto alguien elige tema claro u oscuro.
  const lang = e.target.closest("button[data-lang]");
  if (lang) { applyLang(lang.dataset.lang); return; }
  const th = e.target.closest("button[data-theme]");
  if (th) { setTheme(th.dataset.theme); return; }
  const back = e.target.closest("[data-back]");
  if (back) { showScreen(back.dataset.back); return; }
  const att = e.target.closest("[data-att-url]");
  if (att) {
    openAttachment(att.dataset.attUrl, att.dataset.attName || "", att.dataset.attMime || "");
    return;
  }
  const view = e.target.closest("[data-view]");
  if (view) { setView(view.dataset.view); return; }
  const room = e.target.closest("[data-room]");
  if (room) { setView("team"); openRoom(room.dataset.room); return; }
  if (e.target.closest("#tasks-more")) { cargarMasTareas(); return; }
  if (e.target.closest("#rooms-more")) { cargarMasSalas(); return; }
  const mfilter = e.target.closest("[data-mfilter]");
  if (mfilter) { S.mentionFilter = mfilter.dataset.mfilter; render(); return; }
  const task = e.target.closest("[data-task]");
  if (task) { setTaskStatus(task.dataset.task, task.dataset.to); return; }
  const adv = e.target.closest("[data-advance]");
  if (adv) { openAdvances(adv.dataset.advance, adv.dataset.taskTitle || ""); return; }
  const tdst = e.target.closest("[data-td-status]");
  if (tdst) { changeTaskStatus(tdst.dataset.tdStatus); return; }
  const taskAgent = e.target.closest("[data-task-agent]");
  if (taskAgent) {
    const t = taskById(taskAgent.dataset.taskAgent);
    if (t) { setView("agent"); startTaskInAgent(t, t.goal_id ? goalOf(t.goal_id) : null); }
    return;
  }
  const openT = e.target.closest("[data-task-open]");
  if (openT) { openTaskDetail(openT.dataset.taskOpen); return; }
  const sc = e.target.closest("[data-send-comment]");
  if (sc) {
    if (sc.disabled) return;
    const tid = sc.dataset.sendComment || "";
    const escAttr = typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(tid)
      : tid.replace(/["\\]/g, "\\$&");
    const inp = document.querySelector('input[data-comment="' + escAttr + '"]');
    sc.disabled = true;
    submitComment(tid, inp ? inp.value.trim() : "").finally(() => { sc.disabled = false; });
    return;
  }
  const goal = e.target.closest("[data-goal]");
  if (goal) { openGoal(goal.dataset.goal); return; }
  const tt = e.target.closest("[data-track-tab]");
  if (tt) { S.track.tab = tt.dataset.trackTab; renderTrack(); return; }
  if (e.target.closest("[data-track-clear]")) {
    S.track = { tab: S.track.tab, status: "", q: "", member: "", from: "", to: "" };
    renderTrack();
    return;
  }
  if (e.target.closest("[data-mentions-read]")) {
    const ids = S.mentions.filter((m) => !m.read).map((m) => m.message_id || m.id).filter(Boolean);
    if (ids.length) {
      api("/api/mentions/read", { method: "POST", body: JSON.stringify({ ids }) })
        .then(() => refreshAll())
        .catch((err) => toast(err.message));
    }
    return;
  }
  const af = e.target.closest("[data-alert-filter]");
  if (af) { S.alertFilter = af.dataset.alertFilter; renderAlerts(); return; }
  if (e.target.closest("[data-new-task]")) { openTaskModal(); return; }
  if (e.target.closest("[data-send-alert]")) { openAlertModal(); return; }
  if (e.target.closest("[data-open-goal]")) { openGoalModal(); return; }
  if (e.target.closest("[data-open-focus]")) { openFocusModal(); return; }
  if (e.target.closest("[data-open-period]")) { openPeriodModal(); return; }
  const pf = e.target.closest("[data-period-filter]");
  if (pf) { S.periodFilter = pf.dataset.periodFilter; renderGoals(); return; }
  if (e.target.closest("[data-cap-pick]")) { pickCaptureFolder(); return; }
  if (e.target.closest("[data-cap-scan]")) { scanCapture(); return; }
  if (e.target.closest("[data-cap-apply]")) { applyCapture(); return; }
  if (e.target.closest("[data-cap-all]")) {
    (S.digest && S.digest.candidates || []).forEach((c) => { S.capture.checked[c.id] = true; });
    renderCapture();
    return;
  }
  if (e.target.closest("[data-cap-none]")) { S.capture.checked = {}; renderCapture(); return; }
  if (e.target.closest("[data-cap-reset]")) { S.digest = null; S.capture.checked = {}; renderCapture(); return; }
  const pane = e.target.closest("[data-pane]");
  if (pane) {
    $$(".sheet nav .nav-it").forEach((b) => b.classList.toggle("on", b === pane));
    $$("[data-p]").forEach((d) => { d.style.display = d.dataset.p === pane.dataset.pane ? "block" : "none"; });
  }
});

$("#adv-close").onclick = closeAdvances;
$("#attach-close").onclick = () => {
  $("#attach-view").classList.remove("on");
  $("#attach-body").textContent = "";
};
$("#advances").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeAdvances(); });
$("#adv-upload").onclick = () => conBotonUnaVez($("#adv-upload"), submitAdvance);
$("#close-settings").onclick = settingsClosed;
$("#settings").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) settingsClosed(); });
$("#org-select").addEventListener("change", (e) => { seleccionarOrg(e.target.value); });
$("#logout").onclick = async () => {
  // Si el servidor no revoca el permiso, borrar lo local dejaría la ventana
  // pidiendo entrar de nuevo con la sesión todavía viva: se avisa y no se toca.
  try {
    await api("/api/auth/logout", { method: "POST", body: "{}" });
  } catch (err) {
    toast(err.message);
    return;
  }
  limpiarSesionLocal();
  showScreen("welcome");
};

$("#w-token-save").onclick = () => importarToken("w-token", "w-token-msg");
$("#token-save").onclick = () => importarToken("token-input", "token-msg", () => $("#settings").classList.remove("on"));
$("#menu").onclick = () => $("#side").classList.toggle("open");
$("#reload").onclick = () => {
  S.trackTasks = null;
  loadGoals(true); loadActivity(true); loadTeam(true); loadDecisions(true);
  refreshAll();
  if (S.room) openRoom(S.room);
};

/* ---------- modales nuevos ---------- */
$("#nt-close").onclick = closeTaskModal;
$("#nt-cancel").onclick = closeTaskModal;
$("#nt-create").onclick = () => conBotonUnaVez($("#nt-create"), submitTask);
$("#newtask").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeTaskModal(); });
$("#al-close").onclick = closeAlertModal;
$("#al-cancel").onclick = closeAlertModal;
$("#al-send").onclick = () => conBotonUnaVez($("#al-send"), submitAlert);
$("#alertbox").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeAlertModal(); });
$("#gd-close").onclick = closeGoalDetail;
$("#goaldetail").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeGoalDetail(); });
$("#new-dm").onclick = openDmModal;
$("#dm-close").onclick = closeDmModal;
$("#dm-cancel").onclick = closeDmModal;
$("#dm-send").onclick = () => conBotonUnaVez($("#dm-send"), sendDm);
$("#newdm").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeDmModal(); });
$("#ng-close").onclick = closeGoalModal;
$("#ng-cancel").onclick = closeGoalModal;
$("#ng-create").onclick = () => conBotonUnaVez($("#ng-create"), submitGoal);
$("#newgoal").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeGoalModal(); });
$("#td-close").onclick = closeTaskDetail;
$("#taskdetail").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeTaskDetail(); });
$("#jn-close").onclick = closeJournalModal;
$("#jn-cancel").onclick = closeJournalModal;
$("#jn-undo-one").onclick = undoJournalLast;
$("#journal-modal").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeJournalModal(); });
$("#fm-close").onclick = closeFocusModal;
$("#fm-cancel").onclick = closeFocusModal;
$("#fm-save").onclick = () => conBotonUnaVez($("#fm-save"), saveFocus);
$("#focusmodal").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closeFocusModal(); });
$("#np-close").onclick = closePeriodModal;
$("#np-cancel").onclick = closePeriodModal;
$("#np-create").onclick = () => conBotonUnaVez($("#np-create"), submitPeriod);
$("#newperiod").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) closePeriodModal(); });
$("#bw-close").onclick = () => answerBlockReason(false);
$("#bw-cancel").onclick = () => answerBlockReason(false);
$("#bw-send").onclick = () => answerBlockReason(true);
$("#blockwhy").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) answerBlockReason(false); });
$("#bw-note").addEventListener("keydown", (e) => {
  if (e.key === "Enter") { e.preventDefault(); answerBlockReason(true); }
  else if (e.key === "Escape") { e.preventDefault(); answerBlockReason(false); }
});

function refocus(sel) {
  const el = $(sel);
  if (!el) return;
  el.focus();
  try { el.setSelectionRange(el.value.length, el.value.length); } catch { /* selects no aceptan selección */ }
}
let decTimer = null, trTimer = null, taskTimer = null;
document.addEventListener("input", (e) => {
  const t = e.target;
  // Los buscadores repintan su lista entera: se espera a que la persona deje
  // de teclear en vez de rehacerla en cada tecla.
  if (t.id === "tr-q") {
    S.track.q = t.value;
    clearTimeout(trTimer);
    trTimer = setTimeout(() => { renderTrack(); refocus("#tr-q"); }, 150);
  }
  else if (t.id === "task-q") {
    S.taskQuery = t.value;
    clearTimeout(taskTimer);
    taskTimer = setTimeout(() => { renderTasks(); refocus("#task-q"); }, 150);
  }
  else if (t.id === "cap-folder") { S.capture.folder = t.value; }
  else if (t.id === "cap-since") { S.capture.since = t.value; }
  else if (t.id === "dec-q") {
    clearTimeout(decTimer);
    decTimer = setTimeout(async () => { S.decisionQuery = t.value; await loadDecisions(true); refocus("#dec-q"); }, 350);
  }
});
document.addEventListener("change", (e) => {
  const t = e.target;
  if (t.id === "tr-status") { S.track.status = t.value; renderTrack(); }
  else if (t.id === "tr-member") { S.track.member = t.value; renderTrack(); }
  else if (t.id === "tr-from") { S.track.from = t.value; renderTrack(); }
  else if (t.id === "tr-to") { S.track.to = t.value; renderTrack(); }
  else if (t.id === "task-filter") { S.taskFilter = t.value; renderTasks(); }
  else if (t.matches("[data-cap-cand]")) { S.capture.checked[t.dataset.capCand] = t.checked; renderCapture(); }
});
document.addEventListener("click", async (e) => {
  const one = e.target.closest("[data-alert-one]");
  if (one) {
    await api("/api/alerts/read", { method: "POST", body: JSON.stringify({ ids: [one.dataset.alertOne] }) }).catch(() => {});
    await refreshAll();
    return;
  }
  if (e.target.closest("#mark-alerts")) {
    const ids = S.alerts.filter((a) => !a.read).map((a) => a.id);
    if (!ids.length) return;
    await api("/api/alerts/read", { method: "POST", body: JSON.stringify({ ids }) }).catch(() => {});
    await refreshAll();
  }
});

}
