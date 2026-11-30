import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";

const raiz = resolve("frontend/dist/js");
const archivos = [];
(function recorrer(dir) {
  for (const nombre of readdirSync(dir)) {
    const ruta = join(dir, nombre);
    if (statSync(ruta).isDirectory()) recorrer(ruta);
    else if (ruta.endsWith(".js") || ruta.endsWith(".mjs")) archivos.push(ruta);
  }
})(raiz);

function sinCadenasNiComentarios(fuente) {
  return fuente
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1 ")
    .replace(/`(?:\\[\s\S]|[^`\\])*`/g, "``")
    .replace(/"(?:\\[\s\S]|[^"\\])*"/g, '""')
    .replace(/'(?:\\[\s\S]|[^'\\])*'/g, "''");
}

const exportados = new Map();
const importados = new Map();
const declarados = new Map();
for (const archivo of archivos) {
  const fuente = readFileSync(archivo, "utf8");
  const limpio = sinCadenasNiComentarios(fuente);
  const nombresExportados = new Set();
  for (const m of limpio.matchAll(/export\s+(?:async\s+)?(?:function|const|let|var|class)\s+([A-Za-z_$][\w$]*)/g)) {
    nombresExportados.add(m[1]);
  }
  for (const m of limpio.matchAll(/export\s*\{([^}]+)\}/g)) {
    for (const parte of m[1].split(",")) {
      const nombre = parte.trim().split(/\s+as\s+/).pop();
      if (nombre) nombresExportados.add(nombre);
    }
  }
  exportados.set(archivo, nombresExportados);

  const nombresImportados = new Set();
  for (const m of fuente.matchAll(/import\s*\{([^}]+)\}\s*from\s*["'][^"']*["']/g)) {
    for (const parte of m[1].split(",")) {
      const nombre = parte.trim().split(/\s+as\s+/).pop();
      if (nombre) nombresImportados.add(nombre);
    }
  }
  for (const m of fuente.matchAll(/import\s+\*\s+as\s+([A-Za-z_$][\w$]*)/g)) nombresImportados.add(m[1]);
  for (const m of fuente.matchAll(/import\s+([A-Za-z_$][\w$]*)\s+from/g)) nombresImportados.add(m[1]);
  importados.set(archivo, nombresImportados);

  const nombresDeclarados = new Set();
  for (const m of limpio.matchAll(/(?:function|const|let|var|class)\s+([A-Za-z_$][\w$]*)/g)) nombresDeclarados.add(m[1]);
  for (const m of limpio.matchAll(/(?:async\s*)?\(([^)]*)\)\s*=>/g)) {
    for (const parte of m[1].split(",")) {
      const nombre = parte.trim().replace(/[:=].*$/, "").replace(/^\.\.\./, "").trim();
      if (/^[A-Za-z_$][\w$]*$/.test(nombre)) nombresDeclarados.add(nombre);
    }
  }
  for (const m of limpio.matchAll(/\b(?:function|catch)\s*\(([^)]*)\)/g)) {
    for (const parte of m[1].split(",")) {
      const nombre = parte.trim().replace(/[:=].*$/, "").trim();
      if (/^[A-Za-z_$][\w$]*$/.test(nombre)) nombresDeclarados.add(nombre);
    }
  }
  declarados.set(archivo, nombresDeclarados);
}

const funcionesExportadas = new Map();
for (const [archivo, nombres] of exportados) {
  for (const nombre of nombres) funcionesExportadas.set(nombre, archivo);
}

const fallos = [];
for (const archivo of archivos) {
  const limpio = sinCadenasNiComentarios(readFileSync(archivo, "utf8"));
  const nombresImportados = importados.get(archivo);
  const nombresDeclarados = declarados.get(archivo);
  for (const [nombre, origen] of funcionesExportadas) {
    if (origen === archivo || nombresImportados.has(nombre) || nombresDeclarados.has(nombre)) continue;
    const llamada = new RegExp(`(?<![.\\w$])${nombre.replace(/\$/g, "\\$")}\\s*\\(`);
    if (llamada.test(limpio)) {
      fallos.push(`${relative(raiz, archivo)} llama a ${nombre}() sin importarlo (exportado por ${relative(raiz, origen)})`);
    }
  }
}

if (fallos.length > 0) {
  for (const fallo of fallos) console.error(fallo);
  process.exit(1);
}
console.log(`imports frontend: OK (${archivos.length} archivos)`);
