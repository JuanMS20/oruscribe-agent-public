import { T } from "../i18n.js";
import { $, esc } from "../dom.js";
import { api } from "../api.js";

const AGENT_OR = "https://openrouter.ai/api/v1";
let agentProviders = null;

export async function loadAgentProviders() {
  if (agentProviders) return agentProviders;
  let lista;
  try {
    lista = await api("/api/agent/providers");
  } catch {
    return [];
  }
  agentProviders = Array.isArray(lista) ? lista : [];
  fillProviderSelect();
  return agentProviders;
}

function fillProviderSelect() {
  const sel = $("#agent-provider");
  if (!agentProviders.length) return;
  const elegido = sel.value;
  const hacer = (p) => {
    const o = document.createElement("option");
    o.value = p.id;
    o.textContent = p.name;
    return o;
  };
  sel.textContent = "";
  for (const p of agentProviders) {
    if (p.supported) sel.appendChild(hacer(p));
  }
  const otro = document.createElement("option");
  otro.value = "other";
  otro.textContent = T("agent.providerOther");
  sel.appendChild(otro);
  if ([...sel.options].some((o) => o.value === elegido)) sel.value = elegido;
}

const agentModelCache = new Map();
export async function loadAgentModels(id) {
  const lista = $("#agent-model-options");
  if (!lista) return;
  if (!id || id === "other") { lista.innerHTML = ""; return; }
  if (agentModelCache.has(id)) { paintAgentModels(agentModelCache.get(id)); return; }
  try {
    const r = await api("/api/agent/models?provider=" + encodeURIComponent(id));
    const modelos = (r && r.models) || [];
    agentModelCache.set(id, modelos);
    if ($("#agent-provider").value === id) paintAgentModels(modelos);
  } catch { /* el enlace al catálogo sigue disponible */ }
}

function paintAgentModels(modelos) {
  const lista = $("#agent-model-options");
  if (!lista) return;
  lista.innerHTML = modelos.map((m) =>
    '<option value="' + esc(m.id) + '">' + esc(m.name || m.id) + "</option>"
  ).join("");
}

const providerById = (id) => (agentProviders || []).find((p) => p.id === id);
export const providerByBase = (base) =>
  (agentProviders || []).find((p) => p.supported && p.base_url === base);

export function agentBase() {
  const id = $("#agent-provider").value;
  if (id === "other") return $("#agent-base").value.trim();
  const p = providerById(id);
  if (p) return p.base_url;
  return id === "openrouter" ? AGENT_OR : $("#agent-base").value.trim();
}
