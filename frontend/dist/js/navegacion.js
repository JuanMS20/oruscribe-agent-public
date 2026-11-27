// Navegación, cabecera y repintado de la vista activa.
import { T } from "./i18n.js";
import { $, $$, esc, showEl, migaUI } from "./dom.js";
import { S, counts } from "./state.js";
import { renderBrain } from "./views/brain.js";
import { renderAgent, loadAgent, agentWatch } from "./views/agent.js";
import { renderRooms, renderMessages, loadNotes, renderNotes, refreshChatAlEnfocar } from "./views/team.js";
import {
  loadDecisions, loadTeam, loadPeriods, loadGoals, loadTrack, summary,
  renderPanel, renderTrack, renderGoals, renderPeople, renderMentions, renderTasks,
  renderAlerts, renderMe, paintBadges,
} from "./views/work.js";
import { renderCapture } from "./views/captura.js";

/* ---------- navigation ---------- */
const HEAD_KEYS = {
  panel: ["head.panel"], track: ["head.track"], brain: ["head.brain"], people: ["head.people"], team: ["head.team"],
  bell: ["head.alerts"], mentions: ["head.team"], tasks: ["head.work"], goals: ["head.org"],
  notes: ["head.local"], capture: ["head.capture"], agent: ["head.agent"],
};

function mentionTabs() {
  const on = (v) => (S.mentionFilter === v ? " on" : "");
  return '<div class="seg2"><button data-mfilter="all" class="' + on("all").trim() + '">' + esc(T("mentions.all")) +
    '</button><button data-mfilter="unread" class="' + on("unread").trim() + '">' + esc(T("mentions.unread")) + "</button></div>";
}

function setHead(name) {
  const c = counts();
  const me = S.me || {};
  const first = (me.name || "").split(" ")[0] || "";
  let sort = T("head.day");
  if (HEAD_KEYS[name]) sort = T(HEAD_KEYS[name][0]);
  let title = "", sub = "", act = "";
  switch (name) {
    case "panel":
      title = "<span>" + esc(T("today.greet")) + ",</span> " + esc(first);
      sub = summary(c.open, c.unread);
      act = (S.setup && S.setup.portable && S.setup.platform === "windows"
        ? '<button class="notice-chip" id="open-install" title="' + esc(T("install.cardSub")) + '"><svg class="i"><use href="#i-download"/></svg><span>' + esc(T("install.open")) + "</span></button>"
        : "") +
        '<button class="btn sm primary" data-new-task="1">' + esc(T("track.newTask")) + "</button>";
      break;
    case "track":
      title = esc(T("head.track"));
      sub = T("sub.track");
      act = '<button class="btn sm primary" data-new-task="1">' + esc(T("track.newTask")) + "</button>";
      break;
    case "people":
      title = esc(T("head.people"));
      sub = T("sub.people");
      act = '<button class="btn sm" data-open-focus="1">' + esc(T("fm.update")) + "</button>";
      break;
    case "brain":
      title = esc(T("head.brain"));
      sub = T("sub.brain");
      break;
    case "tasks":
      title = esc(T("tasks.title"));
      sub = T("sub.tasks");
      act = '<button class="btn sm primary" data-new-task="1">' + esc(T("tasks.new")) + "</button>";
      break;
    case "goals":
      title = esc(T("goals.title"));
      sub = T("sub.goals");
      act = '<button class="btn sm" data-open-period="1">' + esc(T("periods.new")) + "</button>" +
        '<button class="btn sm primary" data-open-goal="1">' + esc(T("goals.new")) + "</button>";
      break;
    case "capture":
      title = esc(T("head.capture"));
      sub = T("sub.capture");
      break;
    case "team":
      title = esc(T("nav.chat"));
      sub = T("sub.team");
      break;
    case "bell":
      title = esc(T("alerts.title"));
      sub = T("sub.alerts");
      act = '<button class="btn sm" id="mark-alerts">' + esc(T("alerts.markAll")) + "</button>" +
        '<button class="btn sm primary" data-send-alert="1">' + esc(T("alerts.send")) + "</button>";
      break;
    case "mentions":
      title = esc(T("mentions.title"));
      sub = T("sub.mentions");
      act = mentionTabs() + (S.mentions.some((m) => !m.read) ? '<button class="btn sm" data-mentions-read="1">' + esc(T("mentions.mark")) + "</button>" : "");
      break;
    case "agent":
      title = esc(T("nav.agent"));
      sub = T("sub.agent");
      break;
    case "notes":
      title = esc(T("nav.notes"));
      sub = T("sub.notes");
      break;
    default:
      title = esc(T("nav.panel"));
  }
  $("#page-kicker").textContent = sort;
  $("#page-title").innerHTML = title;
  $("#page-sub").textContent = S.loaded ? sub : "";
  $("#page-actions").innerHTML = act;
}

export function setView(name) {
  if (name === "today") name = "panel";
  S.view = name;
  migaUI("vista " + name);
  $$(".view").forEach((v) => v.classList.toggle("on", v.id === "v-" + name));
  $$("#v-team, #v-notes").forEach((v) => v.classList.remove("open"));
  $$(".side [data-view]").forEach((b) => {
    const on = b.dataset.view === name;
    b.classList.toggle("on", on);
    // La selección del menú no puede vivir solo en el color de fondo: los
    // lectores de pantalla la leen por aria-current.
    if (on) b.setAttribute("aria-current", "page"); else b.removeAttribute("aria-current");
  });
  const more = $("#side-more");
  if (more && more.querySelector('[data-view="' + name + '"]')) more.open = true;
  $("#side").classList.remove("open");
  // La vista también queda en el body: el botón flotante se aparta del
  // compositor del chat del equipo, que ocupa la esquina inferior derecha.
  document.body.dataset.currentView = name;
  // El botón flotante sobra dentro del propio chat; en el resto de pantallas
  // mantiene el acceso a un clic y no deja el chat escondido tras un icono.
  showEl($("#chat-fab"), name !== "agent");
  if (name === "notes") loadNotes();
  if (name === "agent") loadAgent(); else agentWatch(false);
  if (name === "track") loadTrack(false);
  if (name === "people") loadTeam(false);
  if (name === "brain") { loadTeam(false); loadDecisions(false); }
  if (name === "goals") { loadGoals(false); loadPeriods(false); }
  render();
  // Al volver al chat, la sala abierta se pone al día con el mismo tope que el
  // foco: el repaso periódico no corre mientras la persona está en otra vista,
  // pero entrar y salir de Chat tampoco puede disparar una lectura por clic.
  if (name === "team") refreshChatAlEnfocar();
}

export function render() {
  if (!S.me) return;
  renderMe();
  const view = S.view || "panel";
  if (view === "panel") renderPanel();
  else if (view === "track") renderTrack();
  else if (view === "brain") renderBrain();
  else if (view === "goals") renderGoals();
  else if (view === "people") renderPeople();
  else if (view === "tasks") renderTasks();
  else if (view === "bell") renderAlerts();
  else if (view === "mentions") renderMentions();
  else if (view === "team") { renderRooms(); if (S.room) renderMessages(); }
  else if (view === "notes") renderNotes();
  else if (view === "agent") renderAgent();
  else if (view === "capture") renderCapture();
  setHead(view);
  paintBadges();
}
