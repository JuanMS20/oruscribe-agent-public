import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [, , url, edgePath, portArg] = process.argv;
if (!url || !edgePath) {
  console.error("uso: node smoke-ui-render.mjs <url> <edge.exe> [puerto]");
  process.exit(2);
}
const port = Number(portArg || 9335);
const profile = mkdtempSync(join(tmpdir(), "oru-edge-"));
const edge = spawn(
  edgePath,
  [
    "--headless=new",
    "--disable-gpu",
    "--no-sandbox",
    "--no-first-run",
    `--user-data-dir=${profile}`,
    `--remote-debugging-port=${port}`,
    url,
  ],
  { stdio: "ignore" },
);

const esperar = (ms) => new Promise((r) => setTimeout(r, ms));

async function objetivo() {
  for (let i = 0; i < 80; i += 1) {
    try {
      const r = await fetch(`http://127.0.0.1:${port}/json/list`);
      if (r.ok) {
        const lista = await r.json();
        const pagina = lista.find((t) => t.type === "page" && t.webSocketDebuggerUrl);
        if (pagina) return pagina;
      }
    } catch {}
    await esperar(250);
  }
  throw new Error("el navegador no expuso ninguna página por CDP");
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

const expresion = String.raw`(async () => {
  const out = [];
  const errores = [];
  window.addEventListener("error", (e) => errores.push("window: " + e.message));
  window.addEventListener("unhandledrejection", (e) => errores.push("promesa: " + ((e.reason && e.reason.message) || e.reason)));
  const { S } = await import("/js/state.js");
  const nav = await import("/js/navegacion.js");
  S.me = {
    user_id: "u1", id: "u1", name: "Ana Prueba", email: "ana@example.com", role: "owner",
    organization: { id: "o1", name: "Equipo Prueba", slug: "equipo-prueba" },
    organizations: [{ id: "o1", name: "Equipo Prueba", slug: "equipo-prueba", role: "owner" }],
    avatar_url: "",
  };
  S.loaded = true;
  S.tasks = []; S.rooms = []; S.alerts = []; S.notes = []; S.goals = []; S.mentions = [];
  S.teams = []; S.activity = []; S.decisions = []; S.periods = []; S.convs = [];
  S.agentDocs = []; S.agentImages = []; S.agentFolders = []; S.messages = new Map();
  S.settings = { platform: "windows", autostart: false, autoUpdate: true, telemetry: false, doorbell: true };
  S.setup = { installed: true, portable: false, platform: "windows" };
  S.agent = {
    configured: false, needs_login: false, kind: "", mode: "ask", folders: [], programs: [],
    rules: [], approvals: [], conversations: [], running: false,
  };
  S.agentFormReady = true;
  const ahora = new Date().toISOString();
  const tarea = (id, status, priority) => ({ id, title: "Tarea " + id, status, priority, assigned_to: "u1", due_date: ahora, start_date: ahora, tags: ["demo"], points: 3, goal_id: "g1", created_at: ahora, updated_at: ahora });
  const vistas = ["panel", "track", "brain", "goals", "people", "tasks", "bell", "mentions", "team", "notes", "agent", "capture"];
  const pasadas = [
    { nombre: "vacío", datos: () => {} },
    { nombre: "con datos", datos: () => {
      S.tasks = [tarea("t1", "in_progress", "high"), tarea("t2", "pending", "critical"), tarea("t3", "done", "low")];
      S.trackTasks = S.tasks;
      S.goals = [{ id: "g1", title: "Meta de prueba", progress_pct: 40, pct: 40, cells_done: 2, cells_total: 5, is_primary: true, is_active: true, due_date: ahora, mode: "percent", weight: 1, created_at: ahora, workers_summary: [{ id: "u1", name: "Ana Prueba", done: 2, total: 5 }], needs_attention: true }];
      S.periods = [{ id: "p1", name: "Trimestre", starts_on: ahora, ends_on: ahora, is_active: true }];
      S.alerts = [{ id: "a1", type: "blocker", message: "Aviso de prueba", read: false, created_at: ahora }];
      S.mentions = [{ id: "m1", body: "Hola equipo", read: false, created_at: ahora, author: { id: "u2", name: "Luis" }, room: { id: "r1", name: "General" } }];
      S.teams = [{ id: "e1", name: "Equipo", workers: [{ user: { id: "u2", name: "Luis", role: "worker" }, role: "worker" }] }];
      S.activity = [{ id: "ev1", type: "task_status_changed", task_title: "Tarea t1", to_status: "done", created_at: ahora, actor: { id: "u2", name: "Luis" } }];
      S.decisions = [{ id: "d1", title: "Decisión de prueba", body: "Detalle", created_at: ahora }];
      S.rooms = [{ id: "r1", name: "General", unread: 2, last_message: { body: "Hola", created_at: ahora }, with: { id: "u2", name: "Luis" } }];
      S.notes = [{ id: "n1", title: "Nota de prueba", body: "Contenido", created_at: ahora }];
      S.convs = [{ id: "c1", title: "Conversación de prueba", messages: 2, updated_at: ahora }];
      S.agent = {
        configured: true, needs_login: false, kind: "openai", base_url: "https://api.example.com", model: "demo",
        mode: "ask", key_hint: "sk-…demo", running: false,
        messages: [{ role: "user", content: "Hola" }, { role: "assistant", content: "Listo" }],
        steps: [{ at: ahora, kind: "tool_call", tool: "write_file", text: "C:\\repo\\a.txt" }],
        approvals: [{ id: "ap1", tool: "write_file", action: "write", text: "C:\\repo\\a.txt", at: ahora, rule_pattern: "" }],
        draft: "", conv_id: "", tokens_in: 12, tokens_out: 34, folders: ["C:\\repo"], programs: ["git"],
        wake_enabled: false, wake_per_minute: 3, wake_per_day: 20, wake_tokens_per_day: 20000,
        wake_log: [], last_error: "",
      };
      S.agentDocs = [{ name: "AGENTS.md", path: "C:\\repo\\AGENTS.md" }];
      S.agentImages = [];
      S.agentFolders = ["C:\\repo"];
      S.messages = new Map([["r1", [{ id: "ms1", body: "Hola", created_at: ahora, author: { id: "u2", name: "Luis" } }]]]);
      S.room = { id: "r1", name: "General" };
    } },
  ];
  for (const pasada of pasadas) {
    pasada.datos();
    for (const vista of vistas) {
      S.view = vista;
      try {
        nav.render();
        const el = document.querySelector("#v-" + vista);
        out.push({ vista: pasada.nombre + ":" + vista, ok: true, html: el ? el.innerHTML.length : -1 });
      } catch (e) {
        out.push({ vista: pasada.nombre + ":" + vista, ok: false, error: String((e && e.stack) || e) });
      }
    }
  }
  return JSON.stringify({ vistas: out, errores });
})()`;

let codigo = 0;
try {
  const pagina = await objetivo();
  const cdp = await conectar(pagina);
  await cdp.enviar("Runtime.enable");
  await cdp.enviar("Page.enable");
  await cdp.enviar("Page.navigate", { url });
  for (let i = 0; i < 60; i += 1) {
    const estado = await cdp.enviar("Runtime.evaluate", {
      expression: "location.origin + location.pathname",
      returnByValue: true,
    });
    if (String(estado.result.value || "").startsWith("http")) break;
    await esperar(250);
  }
  const resultado = await cdp.enviar("Runtime.evaluate", {
    expression: expresion,
    awaitPromise: true,
    returnByValue: true,
  });
  if (resultado.exceptionDetails) {
    console.error("excepción al evaluar:", JSON.stringify(resultado.exceptionDetails, null, 2));
    codigo = 1;
  } else {
    const datos = JSON.parse(resultado.result.value);
    for (const vista of datos.vistas) {
      if (vista.ok && vista.html > 0) console.log(`ok ${vista.vista} (${vista.html} bytes de HTML)`);
      else if (vista.ok) {
        console.error(`FALLO ${vista.vista}: no pintó nada`);
        codigo = 1;
      } else {
        console.error(`FALLO ${vista.vista}: ${vista.error}`);
        codigo = 1;
      }
    }
    for (const error of datos.errores) {
      console.error(`error de página: ${error}`);
      codigo = 1;
    }
    if (codigo === 0) console.log(`vistas pintadas: ${datos.vistas.length}`);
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
