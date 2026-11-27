import { T } from "./i18n.js";
import { $, toast, copiarTexto } from "./dom.js";
import { S, R } from "./state.js";
import { setView } from "./navegacion.js";
import { showScreen } from "./sesion.js";
import {
  agentAction, loadAgent, openConversation, updateAgentSend, paintFolders,
  revokeAgentRule, paintAgentDocs, paintAgentImages, agentSpeak, agentApprove,
  desarmarAprobacion, repaintApprovals, agentSend, syncAgentForm, setAgentModeQuick,
  attachAgentFile, agentDictate,
} from "./views/agent.js";
import { loadAgentModels } from "./views/agent-proveedores.js";

export function wireAgent() {
/* ---------- agente: cableado ---------- */
document.addEventListener("click", (e) => {
  const act = e.target.closest("[data-agent-act]");
  if (act) {
    const name = act.dataset.agentAct;
    if (name === "settings") { S.agentEdit = true; setView("agent"); return; }
    if (name === "login") { showScreen("welcome"); return; }
    agentAction(name);
  }
  const aretry = e.target.closest("[data-agent-retry]");
  if (aretry) loadAgent();
  const conv = e.target.closest("[data-conv]");
  if (conv) openConversation(conv.dataset.conv);
  const sug = e.target.closest("[data-agent-suggest]");
  if (sug) {
    const input = $("#agent-input");
    input.value = sug.dataset.agentSuggest;
    input.focus();
    updateAgentSend();
  }
  const quitar = e.target.closest("[data-folder-remove]");
  if (quitar) {
    S.agentFolders = S.agentFolders.filter((f) => f !== quitar.dataset.folderRemove);
    paintFolders();
  }
  const rev = e.target.closest("[data-revoke-rule]");
  if (rev) revokeAgentRule(rev.dataset.revokeRule);
  const doc = e.target.closest("[data-agent-doc]");
  if (doc) {
    S.agentDocs.splice(Number(doc.dataset.agentDoc), 1);
    paintAgentDocs();
    updateAgentSend();
  }
  const img = e.target.closest("[data-agent-image]");
  if (img) {
    S.agentImages.splice(Number(img.dataset.agentImage), 1);
    paintAgentImages();
    updateAgentSend();
  }
  const speak = e.target.closest("[data-agent-speak]");
  if (speak) {
    const mensaje = (S.agent && S.agent.messages && S.agent.messages[Number(speak.dataset.agentSpeak)]) || null;
    if (mensaje) agentSpeak(mensaje.content, speak);
  }
  const copyReply = e.target.closest("[data-agent-copy]");
  if (copyReply) {
    const mensaje = (S.agent && S.agent.messages && S.agent.messages[Number(copyReply.dataset.agentCopy)]) || null;
    if (mensaje && mensaje.content) {
      copiarTexto(mensaje.content).then(() => toast(T("agent.copied"))).catch((err) => toast(err.message));
    }
  }
  const ap = e.target.closest("[data-approve]");
  if (ap) {
    const id = ap.dataset.approve;
    if (ap.dataset.decision !== "yes") { desarmarAprobacion(); agentApprove(id, false, false); return; }
    if (R.approvalArmed && R.approvalArmed.id === id && Date.now() < R.approvalArmed.hasta) {
      const tarjeta = ap.closest(".agent-approval");
      const recordar = !!(tarjeta && tarjeta.querySelector("[data-remember]:checked"));
      desarmarAprobacion();
      agentApprove(id, true, recordar);
    } else {
      // Armar no aprueba nada: repinta la tarjeta pidiendo confirmación y se
      // desarma sola, para que un segundo clic distraído no escriba nada. La
      // casilla de Recordar se lee al confirmar, no al armar.
      desarmarAprobacion();
      R.approvalArmed = { id, hasta: Date.now() + 6000, timer: setTimeout(() => { desarmarAprobacion(); repaintApprovals(); }, 6000) };
      repaintApprovals();
    }
  }
});
document.addEventListener("keydown", (e) => {
  if (e.target.id !== "agent-input" || e.key !== "Enter" || e.shiftKey || e.isComposing) return;
  e.preventDefault();
  if (!S.agent || !S.agent.running) agentSend();
});
document.addEventListener("input", (e) => {
  if (e.target.id === "agent-input") updateAgentSend();
  else if (e.target.closest("#agent-setup")) syncAgentForm();
});
document.addEventListener("change", (e) => {
  if (e.target.closest("#agent-setup")) syncAgentForm();
  if (e.target.id === "agent-convs" && e.target.value) openConversation(e.target.value);
  if (e.target.id === "agent-mode-quick") setAgentModeQuick(e.target.value);
});
$("#agent-provider").addEventListener("change", () => loadAgentModels($("#agent-provider").value));
$("#agent-attach").onclick = () => $("#agent-file").click();
$("#agent-file").onchange = async (e) => {
  const files = [...(e.target.files || [])];
  e.target.value = "";
  for (const f of files) await attachAgentFile(f);
};
$("#agent-mic").onclick = () => agentDictate();
// "toggle" no sube por el árbol: se escucha en captura para recordar qué pasos están abiertos.
$("#agent-log").addEventListener("toggle", (e) => {
  const d = e.target;
  if (!d.dataset || !d.dataset.step) return;
  if (d.open) S.agentOpen.add(d.dataset.step); else S.agentOpen.delete(d.dataset.step);
}, true);

}
