import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [, , url, edgePath, cdpPortArg, folder] = process.argv;
if (!url || !edgePath || !folder) {
  console.error("uso: node smoke-ui-auth.mjs <url> <edge.exe> <puerto-cdp> <carpeta>");
  process.exit(2);
}
const cdpPort = Number(cdpPortArg || 9336);
const profile = mkdtempSync(join(tmpdir(), "oru-edge-auth-"));
const edge = spawn(
  edgePath,
  [
    "--headless=new",
    "--disable-gpu",
    "--no-sandbox",
    "--no-first-run",
    `--user-data-dir=${profile}`,
    `--remote-debugging-port=${cdpPort}`,
    url,
  ],
  { stdio: "ignore" },
);

const esperar = (ms) => new Promise((r) => setTimeout(r, ms));

async function objetivo() {
  for (let i = 0; i < 80; i += 1) {
    try {
      const r = await fetch(`http://127.0.0.1:${cdpPort}/json/list`);
      if (r.ok) {
        const lista = await r.json();
        const paginas = lista.filter((t) => t.type === "page" && t.webSocketDebuggerUrl);
        const pagina = paginas.find((t) => /^http:\/\/(127\.0\.0\.1|localhost)/.test(t.url)) || paginas[0];
        if (pagina) return pagina;
      }
    } catch {}
    await esperar(250);
  }
  throw new Error("el navegador no expuso la página de la app");
}

function conectar(pagina) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(pagina.webSocketDebuggerUrl);
    const pendientes = new Map();
    let siguiente = 0;
    ws.addEventListener("open", () => {
      resolve({
        enviar(method, params) {
          const id = ++siguiente;
          return new Promise((ok, mal) => {
            pendientes.set(id, { ok, mal });
            ws.send(JSON.stringify({ id, method, params }));
          });
        },
        cerrar() {
          ws.close();
        },
      });
    });
    ws.addEventListener("message", (evento) => {
      const mensaje = JSON.parse(evento.data);
      const pendiente = pendientes.get(mensaje.id);
      if (!pendiente) return;
      pendientes.delete(mensaje.id);
      if (mensaje.error) pendiente.mal(new Error(mensaje.error.message));
      else pendiente.ok(mensaje.result);
    });
    ws.addEventListener("error", () => reject(new Error("falló la conexión CDP")));
  });
}

const flujo = String.raw`(async () => {
  const CARPETA = ${JSON.stringify(folder)};
  const esperar = (ms) => new Promise((r) => setTimeout(r, ms));
  const hasta = async (fn, ms = 10000) => {
    const fin = Date.now() + ms;
    while (Date.now() < fin) {
      const valor = fn();
      if (valor) return valor;
      await esperar(200);
    }
    return null;
  };
  const errores = [];
  window.addEventListener("error", (e) => errores.push("window: " + e.message));
  window.addEventListener("unhandledrejection", (e) => errores.push("promesa: " + ((e.reason && e.reason.message) || e.reason)));
  const { S } = await import("/js/state.js");
  const pantalla = await hasta(() => {
    const p = document.querySelector(".screen.on");
    return p && p.dataset.screen === "app" && S.loaded ? p : null;
  });
  if (!pantalla) return JSON.stringify({ ok: false, motivo: "no llegó a la pantalla principal", errores });
  const inicial = {
    me: S.me && S.me.name,
    org: S.me && S.me.organization && S.me.organization.name,
    tareas: (S.tasks || []).map((t) => t.title),
    metas: (S.goals || []).map((g) => g.title),
    salas: (S.rooms || []).map((r) => r.name || r.id),
  };
  document.querySelector('[data-view="agent"]').click();
  const añadir = await hasta(() => document.querySelector('[data-agent-act="addfolder"]'));
  if (!añadir) return JSON.stringify({ ok: false, motivo: "sin botón Añadir carpeta", inicial, errores });
  añadir.click();
  const modal = await hasta(() => {
    const m = document.querySelector("#foldermodal");
    return m && m.classList.contains("on") ? m : null;
  });
  if (!modal) return JSON.stringify({ ok: false, motivo: "no abrió el modal manual", inicial, errores });
  const entrada = document.querySelector("#fld-path");
  entrada.value = CARPETA;
  entrada.dispatchEvent(new Event("input", { bubbles: true }));
  document.querySelector("#fld-send").click();
  const agregada = await hasta(() => (S.agentFolders || []).includes(CARPETA));
  if (!agregada) return JSON.stringify({ ok: false, motivo: "la carpeta no entró al estado", inicial, carpetas: S.agentFolders, errores });
  const antesGuardar = (S.agentFolders || []).slice();
  document.querySelector('[data-agent-act="save"]').click();
  const guardada = await hasta(() => S.agent && (S.agent.folders || []).includes(CARPETA));
  if (!guardada) return JSON.stringify({ ok: false, motivo: "la carpeta no se guardó", inicial, antesGuardar, carpetas: S.agent && S.agent.folders, mensaje: (document.querySelector("#agent-setup-msg") || {}).textContent, errores });
  const caja = document.querySelector("#agent-input");
  caja.value = "Mensaje de humo autenticado";
  caja.dispatchEvent(new Event("input", { bubbles: true }));
  const enviar = document.querySelector("#agent-send");
  if (enviar.disabled) return JSON.stringify({ ok: false, motivo: "Enviar sigue deshabilitado", inicial, errores });
  enviar.click();
  const mensaje = await hasta(() => (S.agent && (S.agent.messages || []).some((m) => m.role === "user" && m.content === "Mensaje de humo autenticado")));
  if (!mensaje) return JSON.stringify({ ok: false, motivo: "el mensaje no quedó en el agente", inicial, mensajes: S.agent && S.agent.messages, errores });
  document.querySelector('[data-view="tasks"]').click();
  const texto = await hasta(() => {
    const t = (document.querySelector("#v-tasks") || {}).innerText || "";
    return t.includes("Ordenar facturas") ? t : null;
  });
  if (!texto) return JSON.stringify({ ok: false, motivo: "la tarea no apareció en Mis tareas", inicial, errores });
  const boton = document.querySelector('[data-task="t1"][data-to="in_progress"]');
  if (boton) boton.click();
  await esperar(1200);
  const pidioEstado = performance.getEntriesByType("resource").some((e) => e.name.includes("/api/tasks/status"));
  return JSON.stringify({
    ok: true,
    inicial,
    carpeta: CARPETA,
    antesGuardar,
    despuesGuardar: S.agent && S.agent.folders,
    mensajes: (S.agent && S.agent.messages || []).map((m) => ({ role: m.role, content: String(m.content || "").slice(0, 100) })),
    tareaVisible: texto.includes("Ordenar facturas"),
    pidioEstado,
    errores,
  });
})()`;

let codigo = 0;
try {
  const pagina = await objetivo();
  const cdp = await conectar(pagina);
  await cdp.enviar("Runtime.enable");
  const resultado = await cdp.enviar("Runtime.evaluate", {
    expression: flujo,
    awaitPromise: true,
    returnByValue: true,
  });
  if (resultado.exceptionDetails) {
    console.error("excepción al evaluar:", JSON.stringify(resultado.exceptionDetails, null, 2));
    codigo = 1;
  } else {
    const datos = JSON.parse(resultado.result.value);
    if (!datos.ok) {
      console.error("FALLO:", datos.motivo);
      console.error(JSON.stringify(datos, null, 2));
      codigo = 1;
    } else if (datos.inicial.me !== "Ana Núñez" || !datos.inicial.tareas.includes("Ordenar facturas")) {
      console.error("FALLO: la pantalla autenticada no trajo los datos del backend falso");
      console.error(JSON.stringify(datos, null, 2));
      codigo = 1;
    } else if (!datos.despuesGuardar.includes(folder) || !datos.pidioEstado || !datos.tareaVisible) {
      console.error("FALLO: faltó una parte del flujo");
      console.error(JSON.stringify(datos, null, 2));
      codigo = 1;
    } else if (datos.errores.length) {
      console.error("FALLO: errores de página:", datos.errores.join("; "));
      codigo = 1;
    } else {
      console.log(JSON.stringify(datos, null, 2));
      console.log("UI autenticada: estado, agente, carpeta, guardado, mensaje y tarea verificados");
    }
  }
  cdp.cerrar();
} catch (error) {
  console.error(`FALLO: ${error.message}`);
  codigo = 1;
} finally {
  edge.kill();
  await esperar(300);
  rmSync(profile, { recursive: true, force: true });
}
process.exit(codigo);
