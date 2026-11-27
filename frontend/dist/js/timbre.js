import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { R } from "./state.js";

export function paintConn(on) {
  R.connOn = on;
  for (const id of ["#conn-pill", "#ac-pill"]) {
    const el = $(id);
    if (!el) continue;
    el.classList.toggle("off", !on);
    el.innerHTML = '<span class="dot"></span><span>' + esc(T(on ? "conn.ok" : "conn.off")) + "</span>";
  }
}

export function paintDoorbell(on) {
  const el = $("#ac-doorbell");
  if (!el) return;
  el.innerHTML = '<span class="dot"' + (on ? "" : ' style="background:var(--muted)"') + "></span><span>" + esc(T(on ? "set.doorbellOn" : "set.doorbellOff")) + "</span>";
  el.style.opacity = on ? "" : ".6";
}
