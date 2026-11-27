import { $$, esc } from "./dom.js";

export function emptyState(icon, title, sub) {
  return '<div class="empty"><svg class="i"><use href="#' + icon + '"/></svg><b>' + esc(title) + "</b><p>" + esc(sub) + "</p></div>";
}

export function setTheme(t) {
  if (t === "auto") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.dataset.theme = t;
  localStorage.setItem("theme", t);
  $$("button[data-theme]").forEach((b) => b.classList.toggle("on", b.dataset.theme === t));
}
