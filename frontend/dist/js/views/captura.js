import { T } from "../i18n.js";
import { $, esc, md, toast } from "../dom.js";
import { api, LONG_ACTION_TIMEOUT_MS } from "../api.js";
import { S } from "../state.js";
import { refreshAll } from "../carga.js";
import { emptyState } from "../ui.js";

function isoDaysAgo(n) {
  const d = new Date();
  d.setDate(d.getDate() - n);
  return d.toISOString().slice(0, 10);
}

export function renderCapture() {
  const st = S.capture;
  if (!st.since) st.since = isoDaysAgo(7);
  if (st.scanning) {
    $("#v-capture").innerHTML = '<div class="card" style="padding:28px;text-align:center"><span class="spinner"></span> <b>' + esc(T("cap.scanning")) + "</b></div>";
    return;
  }
  const form = '<div class="card" style="padding:16px 18px;margin-bottom:14px">' +
    '<p class="small-muted" style="margin:0 0 14px">' + esc(T("cap.explain")) + "</p>" +
    '<div class="field2"><div class="field"><label class="lbl">' + esc(T("cap.folder")) + '</label>' +
    '<div class="row" style="gap:8px"><input class="input mono" style="flex:1" id="cap-folder" placeholder="' + esc(T("cap.folderPh")) + '" value="' + esc(st.folder || "") + '">' +
    '<button class="btn sm" data-cap-pick="1">' + esc(T("cap.pick")) + "</button></div>" +
    '<p class="fine" style="margin:6px 0 0">' + esc(T("cap.folderHelp")) + "</p></div>" +
    '<div class="field"><label class="lbl">' + esc(T("cap.since")) + '</label><input class="input" id="cap-since" type="date" value="' + esc(st.since) + '"></div></div>' +
    '<div class="row" style="margin-top:12px"><button class="btn sm primary" data-cap-scan="1">' + esc(T("cap.scan")) + "</button></div></div>";

  if (!S.digest) {
    $("#v-capture").innerHTML = form + emptyState("i-refresh", T("cap.empty"), T("cap.emptySub"));
    return;
  }
  const cands = S.digest.candidates || [];
  const checked = st.checked || {};
  const n = cands.filter((c) => checked[c.id]).length;
  let html = form;
  html += '<div class="section-h"><h2>' + esc(T("cap.draft")) + "</h2><small>" + cands.length + " " + esc(T("cap.candidates")) + " · " + n + " " + esc(T("cap.checked")) + "</small>" +
    '<button class="link" data-cap-reset="1">' + esc(T("cap.scanAnother")) + "</button></div>";
  html += cands.map((c) => '<label class="cand"><input type="checkbox" data-cap-cand="' + esc(c.id) + '"' + (checked[c.id] ? " checked" : "") + ">" +
    '<div class="cand-body"><b>' + esc(c.title) + "</b>" +
    '<p class="small-muted">' + md((c.description || "").slice(0, 260)) + "</p>" +
    '<div class="gc-meta">' +
      (c.suggested_goal ? '<span class="pill2 sig">' + esc(T("cap.suggested")) + ": " + esc(c.suggested_goal.title) + "</span>" : "") +
      ((c.sources || []).length ? '<span class="pill2">' + esc(T("cap.source")) + ": " + esc(c.sources.join(", ")) + "</span>" : "") +
      ((c.refs || []).length ? '<span class="pill2">' + esc(c.refs.join(", ")) + "</span>" : "") +
    "</div></div></label>").join("");
  html += '<div class="row" style="justify-content:flex-start;margin-top:14px">' +
    '<button class="btn sm" data-cap-all="1">' + esc(T("cap.selectAll")) + "</button>" +
    '<button class="btn sm" data-cap-none="1">' + esc(T("cap.none")) + "</button>" +
    '<button class="btn sm primary" data-cap-apply="1"' + (n ? "" : " disabled") + ">" + esc(T("cap.apply")) + "</button></div>";
  html += '<p class="fine" id="cap-status"></p>';
  $("#v-capture").innerHTML = html;
}

export async function pickCaptureFolder() {
  try {
    const r = await api("/api/agent/pick-folder", { method: "POST", timeout: LONG_ACTION_TIMEOUT_MS });
    if (!r.path) return;
    S.capture.folder = r.path;
    const el = $("#cap-folder");
    if (el) el.value = r.path;
  } catch (err) {
    toast(err.message);
  }
}

export async function scanCapture() {
  const folderEl = $("#cap-folder");
  const sinceEl = $("#cap-since");
  const folder = folderEl ? folderEl.value.trim() : (S.capture.folder || "");
  const since = sinceEl ? sinceEl.value : (S.capture.since || isoDaysAgo(7));
  if (!folder) { toast(T("cap.needFolder")); return; }
  S.capture.folder = folder;
  S.capture.since = since;
  S.capture.scanning = true;
  renderCapture();
  try {
    const d = await api("/api/capture/propose", { method: "POST", body: JSON.stringify({ folder, since }) });
    S.digest = d;
    S.capture.checked = {};
    (d.candidates || []).forEach((c) => { S.capture.checked[c.id] = true; });
  } catch (err) {
    toast(err.message);
  }
  S.capture.scanning = false;
  renderCapture();
}

export async function applyCapture() {
  if (!S.digest) return;
  const checked = S.capture.checked || {};
  const ids = Object.keys(checked).filter((k) => checked[k]);
  if (!ids.length) return;
  const status = $("#cap-status");
  if (status) status.textContent = T("common.loading");
  try {
    await api("/api/capture/apply", { method: "POST", body: JSON.stringify({ digest: S.digest.digest_id, accept: ids }) });
    S.digest = null;
    S.capture.checked = {};
    toast(T("cap.applied"));
    S.trackTasks = null;
    refreshAll();
  } catch (err) {
    if (status) status.textContent = err.message;
  }
}
