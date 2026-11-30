// Punto de entrada de Oruscribe Agente (ES Module nativo, sin bundler).
window.__oruStart = performance.now();

import { boot } from "./sesion.js";
import { wireCommandPalette } from "./comandos.js";
import { wireGeneral } from "./wiring-general.js";
import { wireChat } from "./wiring-chat.js";
import { wireAgent } from "./wiring-agente.js";
import { wireSettings } from "./wiring-ajustes.js";

wireGeneral();
wireChat();
wireAgent();
wireSettings();
wireCommandPalette();
boot();
