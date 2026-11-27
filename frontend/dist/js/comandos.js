// Paleta de comandos Ctrl/Cmd+K.
import { T } from "./i18n.js";
import { $, $$, esc } from "./dom.js";
import { setView } from "./navegacion.js";
import { openTaskModal } from "./views/work.js";
import { agentReset } from "./views/agent.js";
import { refreshAll } from "./carga.js";
import { loadSetup } from "./views/settings.js";

const CMDK = { items: [], sel: 0, open: false };

function cmdkViews() {
  return [
    { label: T("nav.panel"), sub: T("sub.panel"), icon: "i-panel", run: () => setView("panel") },
    { label: T("nav.agent"), sub: T("sub.agent"), icon: "i-zap", run: () => setView("agent") },
    { label: T("nav.track"), sub: T("sub.track"), icon: "i-columns", run: () => setView("track") },
    { label: T("nav.brain"), sub: T("sub.brain"), icon: "i-brain", run: () => setView("brain") },
    { label: T("nav.chat"), sub: T("sub.team"), icon: "i-hash", run: () => setView("team") },
    { label: T("nav.alerts"), sub: T("sub.alerts"), icon: "i-bell", run: () => setView("bell") },
    { label: T("nav.capture"), sub: T("sub.capture"), icon: "i-refresh", run: () => setView("capture") },
    { label: T("nav.mentions"), sub: T("sub.mentions"), icon: "i-at", run: () => setView("mentions") },
    { label: T("nav.tasks"), sub: T("sub.tasks"), icon: "i-tasks", run: () => setView("tasks") },
    { label: T("nav.goals"), sub: T("sub.goals"), icon: "i-target", run: () => setView("goals") },
    { label: T("nav.people"), sub: T("sub.people"), icon: "i-users", run: () => setView("people") },
    { label: T("nav.notes"), sub: T("sub.notes"), icon: "i-notebook", run: () => setView("notes") }
  ];
}

function cmdkActions() {
  return [
    { label: T("track.newTask"), sub: T("cmdk.newTaskSub"), icon: "i-plus", run: openTaskModal },
    { label: T("agent.newChat"), sub: T("cmdk.newChatSub"), icon: "i-zap", run: () => { setView("agent"); agentReset(); } },
    { label: T("common.refresh"), sub: T("cmdk.refreshSub"), icon: "i-refresh", run: () => { refreshAll(); loadSetup(); } },
    { label: T("set.theme"), sub: T("cmdk.themeSub"), icon: "i-moon", run: () => $("#tb-theme").click() },
    { label: T("set.title"), sub: T("cmdk.settingsSub"), icon: "i-settings", run: () => $("#open-settings").click() }
  ];
}

function cmdkRender() {
  const q = ($("#cmdk-q").value || "").trim().toLowerCase();
  const todos = [
    ...cmdkViews().map((it) => ({ ...it, group: T("cmdk.views") })),
    ...cmdkActions().map((it) => ({ ...it, group: T("cmdk.actions") }))
  ];
  CMDK.items = todos.filter((it) => !q || (it.label + " " + it.sub).toLowerCase().includes(q));
  CMDK.sel = 0;
  const list = $("#cmdk-list");
  if (!CMDK.items.length) {
    list.innerHTML = '<p class="cmdk-empty">' + esc(T("cmdk.empty")) + "</p>";
    return;
  }
  let lastGroup = "";
  list.innerHTML = CMDK.items.map((it, i) => {
    const head = it.group !== lastGroup ? '<p class="cmdk-group">' + esc(it.group) + "</p>" : "";
    lastGroup = it.group;
    return head + '<button class="cmdk-it' + (i === 0 ? " on" : "") + '" role="option" aria-selected="' + (i === 0) + '" data-cmdk="' + i + '">' +
    '<span class="cmdk-ic"><svg class="i"><use href="#' + it.icon + '"/></svg></span>' +
    '<span class="cmdk-txt"><b>' + esc(it.label) + "</b><small>" + esc(it.sub) + "</small></span>" +
    (i === 0 ? '<kbd>↵</kbd>' : "") + "</button>";
  }).join("");
}

function cmdkSelect(i) {
  const it = CMDK.items[i];
  if (!it) return;
  cmdkClose();
  it.run();
}

function cmdkMove(d) {
  if (!CMDK.items.length) return;
  CMDK.sel = Math.max(0, Math.min(CMDK.items.length - 1, CMDK.sel + d));
  $$("#cmdk-list .cmdk-it").forEach((el, i) => {
    el.classList.toggle("on", i === CMDK.sel);
    el.setAttribute("aria-selected", i === CMDK.sel ? "true" : "false");
    if (i === CMDK.sel) el.scrollIntoView({ block: "nearest" });
  });
}

function cmdkOpen() {
  CMDK.open = true;
  $("#cmdk").classList.add("on");
  $("#cmdk-q").value = "";
  cmdkRender();
  $("#cmdk-q").focus();
}

function cmdkClose() {
  CMDK.open = false;
  $("#cmdk").classList.remove("on");
}

export function wireCommandPalette() {
  $("#open-cmdk").addEventListener("click", cmdkOpen);
  $("#cmdk-q").addEventListener("input", cmdkRender);
  $("#cmdk-q").addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") { e.preventDefault(); cmdkMove(1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); cmdkMove(-1); }
    else if (e.key === "Enter") { e.preventDefault(); cmdkSelect(CMDK.sel); }
    else if (e.key === "Escape") { e.preventDefault(); cmdkClose(); }
  });
  $("#cmdk-list").addEventListener("click", (e) => {
    const it = e.target.closest("[data-cmdk]");
    if (it) cmdkSelect(Number(it.dataset.cmdk));
  });
  $("#cmdk").addEventListener("mousedown", (e) => { if (e.target === e.currentTarget) cmdkClose(); });
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (CMDK.open) cmdkClose(); else cmdkOpen();
    } else if (e.key === "Escape" && CMDK.open) {
      cmdkClose();
    }
  });
  if (/Mac|iPhone|iPad/.test(navigator.platform || "")) $("#cmdk-key").textContent = "⌘K";
}
