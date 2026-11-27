import { T } from "./i18n.js";
import { $, $$, toast, copiarTexto, focusablesIn } from "./dom.js";
import { api, LONG_ACTION_TIMEOUT_MS } from "./api.js";
import { S, R } from "./state.js";
import { siguienteToggle } from "./estados.mjs";
import {
  setSettingsTrigger, loadSettings, answerAutostart, startUpdatePoll, stopUpdatePoll,
  paintUpdateProgress, openInstall, closeInstall,
} from "./views/settings.js";

export function wireSettings() {
$("#open-settings").addEventListener("click", () => {
  setSettingsTrigger(document.activeElement);
  $("#settings").classList.add("on");
  loadSettings();
  const primera = $("#settings .sheet").querySelector("button, [href], input, select, textarea");
  if (primera) primera.focus();
});

document.addEventListener("keydown", (e) => {
  if (e.key !== "Tab") return;
  const abiertos = $$(".modal.on");
  if (!abiertos.length) return;
  const modal = abiertos[abiertos.length - 1];
  const todos = focusablesIn(modal);
  if (!todos.length) return;
  e.preventDefault();
  const idx = todos.indexOf(document.activeElement);
  const next = e.shiftKey
    ? (idx <= 0 ? todos.length - 1 : idx - 1)
    : (idx === -1 || idx === todos.length - 1 ? 0 : idx + 1);
  todos[next].focus();
});

// Al cerrar un modal, el foco vuelve al control que lo abrió. Sin esto, quien
// usa el teclado aterriza en el cuerpo de la página y pierde su lugar.
const modalTriggers = new Map();
const modalFocusObserver = new MutationObserver((cambios) => {
  for (const cambio of cambios) {
    const el = cambio.target;
    if (!(el instanceof Element) || !el.classList.contains("modal")) continue;
    if (el.classList.contains("on")) {
      if (!modalTriggers.has(el)) modalTriggers.set(el, document.activeElement);
      continue;
    }
    const disparador = modalTriggers.get(el);
    modalTriggers.delete(el);
    if (disparador && disparador.isConnected && typeof disparador.focus === "function") disparador.focus();
  }
});
$$(".modal").forEach((m) => modalFocusObserver.observe(m, { attributes: true, attributeFilter: ["class"] }));
$("#autostart-toggle").onclick = async () => {
  const next = siguienteToggle(S.settings && S.settings.autostart);
  if (next === null) { toast(T("set.unknown")); loadSettings(); return; }
  try {
    await api("/api/settings", { method: "POST", body: JSON.stringify({ autostart: next }) });
    await loadSettings();
    toast(T("set.autostart") + ": " + T(next ? "set.on" : "set.off"));
  } catch (err) {
    toast(err.message);
  }
};
$$("[data-autostart-answer]").forEach((b) => {
  b.onclick = () => answerAutostart(b.dataset.autostartAnswer === "yes");
});
$("#autoupdate-toggle").onclick = async () => {
  const next = siguienteToggle(S.settings && S.settings.autoUpdate);
  if (next === null) { toast(T("set.unknown")); loadSettings(); return; }
  try {
    await api("/api/settings", { method: "POST", body: JSON.stringify({ autoUpdate: next }) });
    await loadSettings();
    toast(T("set.autoUpdate") + ": " + T(next ? "set.on" : "set.off"));
  } catch (err) {
    toast(err.message);
  }
};
const telBtn = $("#telemetry-toggle");
if (telBtn) {
  telBtn.onclick = async () => {
    const next = siguienteToggle(S.settings && S.settings.telemetry);
    if (next === null) { toast(T("set.unknown")); loadSettings(); return; }
    try {
      await api("/api/settings", { method: "POST", body: JSON.stringify({ telemetry: next }) });
      await loadSettings();
      toast(T("set.telemetry") + ": " + T(next ? "set.on" : "set.off"));
    } catch (err) {
      toast(err.message);
    }
  };
}
$("#update-banner-dismiss").onclick = () => {
  R.updateDismissed = (R.updateInfo && R.updateInfo.latest) || "";
  stopUpdatePoll();
  paintUpdateProgress(null);
  $("#update-banner").classList.remove("on");
};
$("#update-banner-go").onclick = async () => {
  const el = $("#update-banner-text");
  const go = $("#update-banner-go");
  go.disabled = true;
  el.textContent = T("update.working");
  // El sondeo arranca antes del POST: la descarga ya está en marcha cuando el
  // servidor empieza a mandar bytes, y el primer dato llega en el primer tick.
  paintUpdateProgress({ phase: "checking" });
  startUpdatePoll();
  try {
    await api("/api/update/apply", { method: "POST", body: "{}", timeout: LONG_ACTION_TIMEOUT_MS });
    stopUpdatePoll();
    paintUpdateProgress(null);
    el.textContent = T("update.restarting");
  } catch (err) {
    stopUpdatePoll();
    el.textContent = T("update.failed");
    paintUpdateProgress({ phase: "error", error: err.message });
    go.disabled = false;
  }
};
$("#copy-diag").onclick = async () => {
  const msg = $("#diag-msg");
  try {
    const d = await api("/api/diagnostics");
    await copiarTexto(d.text || "");
    msg.textContent = T("set.diagDone");
  } catch (err) {
    msg.textContent = err.message;
  }
};

$("#check-update").onclick = async () => {
  const msg = $("#update-msg");
  msg.textContent = T("set.checking");
  try {
    const r = await api("/api/update");
    if (!r.available) {
      msg.textContent = r.configured === false ? T("set.checkFail") : T("set.upToDate");
      return;
    }
    msg.textContent = T("set.updateReady") + " " + (r.latest || "") + " ";
    const go = document.createElement("button");
    go.className = "btn sm primary";
    go.textContent = T("set.doUpdate");
    go.onclick = async () => {
      go.disabled = true;
      msg.textContent = T("update.working");
      paintUpdateProgress({ phase: "checking" });
      startUpdatePoll();
      try {
        await api("/api/update/apply", { method: "POST", body: "{}", timeout: LONG_ACTION_TIMEOUT_MS });
        stopUpdatePoll();
        msg.textContent = T("update.restarting");
      } catch (err) {
        stopUpdatePoll();
        msg.textContent = err.message + (r.url ? " (" + r.url + ")" : "");
        go.disabled = false;
        msg.appendChild(document.createTextNode(" "));
        msg.appendChild(go);
      }
    };
    msg.appendChild(go);
  } catch {
    msg.textContent = T("set.checkFail");
  }
};

document.addEventListener("click", (e) => {
  if (e.target.closest("#open-install")) openInstall();
});
$("#install-close").onclick = closeInstall;
$("#install-cancel").onclick = closeInstall;
$("#install-terms-ok").onchange = (e) => { $("#install-go").disabled = !e.target.checked; };
$("#install-go").onclick = async () => {
  const msg = $("#install-msg");
  msg.textContent = T("install.working");
  try {
    await api("/api/setup/install", {
      method: "POST",
      body: JSON.stringify({ autostart: $("#install-auto").checked, termsVersion: S.setup.termsVersion }),
      timeout: LONG_ACTION_TIMEOUT_MS,
    });
    msg.textContent = T("install.done");
  } catch (err) {
    msg.textContent = err.message;
  }
};

if ($("#uninstall")) {
  $("#uninstall").onclick = async () => {
    const sure = window.confirm(T("set.uninstallSub") + "\n\n" + T("set.uninstall") + "?");
    if (!sure) return;
    try {
      await api("/api/setup/uninstall", { method: "POST", body: JSON.stringify({ keepData: true }), timeout: LONG_ACTION_TIMEOUT_MS });
    } catch (err) {
      toast(err.message);
    }
  };
}

}
