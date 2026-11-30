import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { R } from "./state.js";

// La clave incluye el idioma: cambiar de idioma repinta el texto, pero un
// sondeo que repite el mismo estado ya no reescribe el DOM.
let connPintado = "";
export function paintConn(on) {
  R.connOn = on;
  const texto = T(on ? "conn.ok" : "conn.off");
  const clave = (on ? "1" : "0") + "|" + texto;
  if (clave === connPintado) return;
  connPintado = clave;
  for (const id of ["#conn-pill", "#ac-pill"]) {
    const el = $(id);
    if (!el) continue;
    el.classList.toggle("off", !on);
    el.innerHTML = '<span class="dot"></span><span>' + esc(texto) + "</span>";
  }
}

export function paintDoorbell(on) {
  const el = $("#ac-doorbell");
  if (!el) return;
  el.innerHTML = '<span class="dot"' + (on ? "" : ' style="background:var(--muted)"') + "></span><span>" + esc(T(on ? "set.doorbellOn" : "set.doorbellOff")) + "</span>";
  el.style.opacity = on ? "" : ".6";
}
