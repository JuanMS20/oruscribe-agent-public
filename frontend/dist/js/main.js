// Punto de entrada de Oruscribe Agente (ES Module nativo, sin bundler).
window.__oruStart = performance.now();

import { boot } from "./sesion.js";
import { wireCommandPalette } from "./comandos.js";
import { wireGeneral } from "./wiring-general.js";
import { wireChat } from "./wiring-chat.js";
import { wireAgent } from "./wiring-agente.js";
import { wireSettings } from "./wiring-ajustes.js";

export { applyLang, boot, enterApp, showScreen, noteError, limpiarSesionLocal } from "./sesion.js";
export { refreshAll, cancelarReintentosMe, clearLoadRetry, paintLoadBanner } from "./carga.js";
export { setTheme } from "./ui.js";

export { render, setView } from "./navegacion.js";
export { startLive, stopLive } from "./eventos.js";
export { paintConn, paintDoorbell } from "./timbre.js";

wireGeneral();
wireChat();
wireAgent();
wireSettings();
wireCommandPalette();
boot();
