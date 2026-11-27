//! Telemetría de errores hacia Sentry sin dependencias externas.
//!
//! - Solo envía errores técnicos (panics, fallo al abrir navegador, OAuth,
//!   micrófono, errores JS no controlados, fallos de actualización o agente).
//! - Nunca envía mensajes del chat, contenido de archivos ni secretos: todo
//!   pasa por [`redactar_evento`] (claves API, tokens, JWT y rutas de usuario).
//! - Tope estricto de 10 eventos por hora + deduplicación de 5 minutos para no
//!   saturar red ni cuota.
//! - Si el usuario apaga el interruptor en Ajustes o no hay DSN configurado,
//!   conserva solo el anillo local de los últimos 20 errores para Diagnóstico y
//!   no hace ninguna petición de red.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};

use self::entrega::{Vuelo, enviar_payload};
use self::payload::{armar_payload, con_campo};

const MAX_EVENTOS_POR_HORA: usize = 10;
const VENTANA_HORA: Duration = Duration::from_secs(3600);
const VENTANA_DEDUP: Duration = Duration::from_secs(300);
const MAX_RECIENTES: usize = 20;
const MAX_MENSAJE_CHARS: usize = 512;
const TIMEOUT_ASYNC: Duration = Duration::from_secs(5);
const MAX_FRAMES_STACK: usize = 32;
const MAX_FRAMES_CRUDOS: usize = 96;
const MAX_ERROR_CHARS: usize = 160;
const MAX_MIGAS: usize = 50;
const MAX_MIGA_CHARS: usize = 200;
const MAX_FATALES_POR_HORA: usize = 5;
const MAX_AVISOS_POR_HORA: usize = 5;
const MAX_CLAVES_DEDUP: usize = 256;

/// DSN público de Sentry ya validado y descompuesto en URL de envío y cabecera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentryDsn {
    pub store_url: String,
    pub public_key: String,
}

impl SentryDsn {
    /// Parsea un DSN estándar de Sentry (`https://<key>@<host>[/prefix]/<project_id>`).
    /// Acepta `http://127.0.0.1` o `http://localhost` solo para pruebas locales.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() || raw.chars().any(char::is_control) {
            return None;
        }
        let parsed = reqwest::Url::parse(raw).ok()?;
        let scheme = parsed.scheme();
        let host = parsed.host_str()?;
        let loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
        if scheme != "https" && !(scheme == "http" && loopback) {
            return None;
        }
        let public_key = parsed.username();
        if public_key.is_empty() || public_key.chars().any(|c| !c.is_ascii_alphanumeric()) {
            return None;
        }
        let segmentos: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        let (&project_id, prefijo) = segmentos.split_last()?;
        if project_id.is_empty() || !project_id.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let host_port = match parsed.port() {
            Some(puerto) => format!("{host}:{puerto}"),
            None => host.to_owned(),
        };
        let ruta_prefijo = if prefijo.is_empty() {
            String::new()
        } else {
            format!("/{}", prefijo.join("/"))
        };
        Some(Self {
            store_url: format!("{scheme}://{host_port}{ruta_prefijo}/api/{project_id}/store/"),
            public_key: public_key.to_owned(),
        })
    }

    pub fn auth_header(&self, version: &str) -> String {
        format!(
            "Sentry sentry_version=7, sentry_client=oruscribe-agente/{version}, sentry_key={}",
            self.public_key
        )
    }
}

/// Resuelve el DSN desde entorno (`ORUSCRIBE_SENTRY_DSN`) o valor embebido al compilar.
pub fn dsn_configurado() -> Option<SentryDsn> {
    if let Ok(env_val) = std::env::var("ORUSCRIBE_SENTRY_DSN") {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            return SentryDsn::parse(trimmed);
        }
    }
    option_env!("ORUSCRIBE_SENTRY_DSN").and_then(SentryDsn::parse)
}

/// Evento técnico redactado conservado en el anillo local de diagnóstico.
#[derive(Debug, Clone, Serialize)]
pub struct TelemetryEvent {
    pub at: DateTime<Utc>,
    pub category: String,
    pub level: String,
    pub message: String,
}

/// Paso previo a un error: qué hacía la app justo antes de fallar. Solo texto
/// técnico redactado (nombres de herramienta, estados), nunca contenido de
/// chat ni argumentos.
#[derive(Debug, Clone, Serialize)]
pub struct Miga {
    pub at: DateTime<Utc>,
    pub category: String,
    pub message: String,
}

#[derive(Default)]
struct Estado {
    enviados: VecDeque<Instant>,
    enviados_fatales: VecDeque<Instant>,
    enviados_avisos: VecDeque<Instant>,
    dedup: HashMap<String, Instant>,
    suprimidos: HashMap<String, u64>,
    descartados_por_tope: u64,
    migas: VecDeque<Miga>,
    recientes: VecDeque<TelemetryEvent>,
    en_vuelo: usize,
    entregados: u64,
    fallos: u64,
    ultimo_error: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaludTelemetria {
    Local,
    Configurada,
    Entregando,
    Fallando,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntregaTelemetria {
    pub entregados: u64,
    pub fallos: u64,
    pub ultimo_error: String,
}

static COMPARTIDA: OnceLock<Arc<Telemetry>> = OnceLock::new();

/// Colector y enviador de errores con tope horario, deduplicación y redacción.
pub struct Telemetry {
    enabled: AtomicBool,
    dsn: Option<SentryDsn>,
    version: String,
    estado: Mutex<Estado>,
    sin_vuelo: Condvar,
    http: Option<reqwest::Client>,
}

impl Telemetry {
    pub fn new(enabled: bool, version: impl Into<String>, dsn: Option<SentryDsn>) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT_ASYNC)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok();
        Arc::new(Self {
            enabled: AtomicBool::new(enabled),
            dsn,
            version: version.into(),
            estado: Mutex::new(Estado::default()),
            sin_vuelo: Condvar::new(),
            http,
        })
    }

    pub fn compartida() -> Arc<Self> {
        Arc::clone(
            COMPARTIDA
                .get_or_init(|| Self::new(false, env!("CARGO_PKG_VERSION"), dsn_configurado())),
        )
    }

    pub fn from_env(enabled: bool) -> Arc<Self> {
        let tel = Self::compartida();
        tel.set_enabled(enabled);
        tel
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn salud(&self) -> SaludTelemetria {
        let st = crate::sync::lock(&self.estado);
        if !self.enabled.load(Ordering::Relaxed) || self.dsn.is_none() {
            SaludTelemetria::Local
        } else if st.en_vuelo > 0 {
            SaludTelemetria::Entregando
        } else if !st.ultimo_error.is_empty() {
            SaludTelemetria::Fallando
        } else {
            SaludTelemetria::Configurada
        }
    }

    pub fn entrega(&self) -> EntregaTelemetria {
        let st = crate::sync::lock(&self.estado);
        EntregaTelemetria {
            entregados: st.entregados,
            fallos: st.fallos,
            ultimo_error: st.ultimo_error.clone(),
        }
    }

    fn registrar_resultado(&self, resultado: Result<(), String>) {
        {
            let mut st = crate::sync::lock(&self.estado);
            st.en_vuelo = st.en_vuelo.saturating_sub(1);
            match resultado {
                Ok(()) => {
                    st.entregados += 1;
                    st.ultimo_error.clear();
                }
                Err(error) => {
                    st.fallos += 1;
                    st.ultimo_error = recortar(&error, MAX_ERROR_CHARS);
                }
            }
        }
        self.sin_vuelo.notify_all();
    }

    pub fn flush(&self, timeout: Duration) {
        let limite = Instant::now() + timeout;
        let mut st = crate::sync::lock(&self.estado);
        while st.en_vuelo > 0 {
            let restante = limite.saturating_duration_since(Instant::now());
            if restante.is_zero() {
                break;
            }
            let (siguiente, _) = self
                .sin_vuelo
                .wait_timeout(st, restante)
                .unwrap_or_else(PoisonError::into_inner);
            st = siguiente;
        }
    }

    /// Últimos eventos redactados en memoria para `GET /api/diagnostics`.
    pub fn recent(&self) -> Vec<TelemetryEvent> {
        crate::sync::lock(&self.estado)
            .recientes
            .iter()
            .cloned()
            .collect()
    }

    /// Registra un error técnico y, si la telemetría está activa y dentro de
    /// cuota, lo envía en segundo plano sin bloquear el flujo principal.
    pub fn report(self: &Arc<Self>, category: &str, level: &str, message: &str, extra: Value) {
        let Some((dsn, payload)) = self.preparar_envio(category, level, message, extra) else {
            return;
        };
        let auth = dsn.auth_header(&self.version);
        let url = dsn.store_url;
        let http = self.http.clone();
        let envio = async move { enviar_payload(http, url, auth, payload).await };

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let guarda = Vuelo::nuevo(self);
            handle.spawn(async move {
                let resultado = envio.await;
                guarda.cerrar(resultado);
            });
            return;
        }
        let guarda = Vuelo::nuevo(self);
        let hilo = std::thread::Builder::new()
            .name("orus-telemetry".to_owned())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => guarda.cerrar(rt.block_on(envio)),
                    Err(_) => guarda.cerrar(Err("sin runtime para telemetría".to_owned())),
                }
            });
        drop(hilo);
    }

    pub fn report_text(self: &Arc<Self>, category: &str, level: &str, message: &str) {
        self.report(category, level, message, Value::Null);
    }

    pub fn report_panic(self: &Arc<Self>, message: &str) {
        self.report_panic_con_plazo(message, Duration::from_secs(2));
    }

    fn report_panic_con_plazo(self: &Arc<Self>, message: &str, plazo: Duration) {
        let traza = std::backtrace::Backtrace::force_capture().to_string();
        let frames = sin_internos_de_panico(frames_de_backtrace(&traza));
        let extra = json!({ "stacktrace": { "frames": frames } });
        let Some((dsn, payload)) = self.preparar_envio("shell.panic", "fatal", message, extra)
        else {
            return;
        };
        let auth = dsn.auth_header(&self.version);
        let url = dsn.store_url;
        let http = self.http.clone();
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let hilo = std::thread::Builder::new()
            .name("orus-panic-report".to_owned())
            .spawn(move || {
                let resultado = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(enviar_payload(http, url, auth, payload)),
                    Err(error) => Err(format!("sin runtime para telemetría: {error}")),
                };
                let _ = tx.send(resultado);
            });
        if hilo.is_err() {
            self.registrar_resultado(Err("sin hilo para reporte de pánico".to_owned()));
            return;
        }
        let resultado = match rx.recv_timeout(plazo) {
            Ok(resultado) => resultado,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("reporte de pánico agotó el timeout".to_owned())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err("hilo de reporte de pánico desconectado".to_owned())
            }
        };
        self.registrar_resultado(resultado);
    }

    fn preparar_envio(
        &self,
        category: &str,
        level: &str,
        message: &str,
        extra: Value,
    ) -> Option<(SentryDsn, Value)> {
        let categoria = recortar(category.trim(), 64);
        if categoria.is_empty() {
            return None;
        }
        let nivel = match level {
            "fatal" | "error" | "warning" | "info" => level,
            _ => "error",
        };
        let limpio = redactar_evento(message);
        if limpio.is_empty() {
            return None;
        }
        let clave_dedup = format!("{categoria}|{limpio}");
        let ahora = Instant::now();
        let fatal = nivel == "fatal";

        let permitido = {
            let mut st = crate::sync::lock(&self.estado);
            if st.recientes.len() >= MAX_RECIENTES {
                st.recientes.pop_front();
            }
            st.recientes.push_back(TelemetryEvent {
                at: Utc::now(),
                category: categoria.clone(),
                level: nivel.to_owned(),
                message: limpio.clone(),
            });

            if !self.enabled.load(Ordering::Relaxed) || self.dsn.is_none() {
                None
            } else {
                st.enviados
                    .retain(|t| ahora.saturating_duration_since(*t) < VENTANA_HORA);
                st.enviados_fatales
                    .retain(|t| ahora.saturating_duration_since(*t) < VENTANA_HORA);
                st.enviados_avisos
                    .retain(|t| ahora.saturating_duration_since(*t) < VENTANA_HORA);
                st.dedup
                    .retain(|_, t| ahora.saturating_duration_since(*t) < VENTANA_DEDUP);
                if st.dedup.contains_key(&clave_dedup) {
                    if st.suprimidos.len() < MAX_CLAVES_DEDUP
                        || st.suprimidos.contains_key(&clave_dedup)
                    {
                        *st.suprimidos.entry(clave_dedup).or_insert(0) += 1;
                    }
                    None
                } else {
                    let aviso = matches!(nivel, "warning" | "info");
                    let (cola, tope) = if fatal {
                        (&mut st.enviados_fatales, MAX_FATALES_POR_HORA)
                    } else if aviso {
                        (&mut st.enviados_avisos, MAX_AVISOS_POR_HORA)
                    } else {
                        (&mut st.enviados, MAX_EVENTOS_POR_HORA)
                    };
                    if cola.len() >= tope {
                        st.descartados_por_tope += 1;
                        None
                    } else {
                        cola.push_back(ahora);
                        let repetidos = st.suprimidos.remove(&clave_dedup).unwrap_or(0);
                        st.dedup.insert(clave_dedup, ahora);
                        let descartados = std::mem::take(&mut st.descartados_por_tope);
                        st.en_vuelo += 1;
                        Some((repetidos, descartados, st.migas.iter().cloned().collect()))
                    }
                }
            }
        };

        let (repetidos, descartados, migas): (u64, u64, Vec<Miga>) = permitido?;
        let dsn = self.dsn.clone()?;
        let mut extra = extra;
        if repetidos > 0 {
            extra = con_campo(extra, "suppressed_duplicates", json!(repetidos));
        }
        if descartados > 0 {
            extra = con_campo(extra, "dropped_by_rate_limit", json!(descartados));
        }
        let payload = armar_payload(&self.version, &categoria, nivel, &limpio, extra, &migas);
        Some((dsn, payload))
    }

    /// Anota un paso previo en el anillo de migas (últimas 50). No hace red:
    /// viaja dentro de los eventos que se envíen después.
    pub fn breadcrumb(&self, category: &str, message: &str) {
        let categoria = recortar(category.trim(), 48);
        let mensaje = recortar(&redactar_evento(message), MAX_MIGA_CHARS);
        if categoria.is_empty() || mensaje.is_empty() {
            return;
        }
        let mut st = crate::sync::lock(&self.estado);
        if st.migas.len() >= MAX_MIGAS {
            st.migas.pop_front();
        }
        st.migas.push_back(Miga {
            at: Utc::now(),
            category: categoria,
            message: mensaje,
        });
    }

    /// Las migas en orden cronológico, para Diagnóstico.
    pub fn migas(&self) -> Vec<Miga> {
        crate::sync::lock(&self.estado)
            .migas
            .iter()
            .cloned()
            .collect()
    }
}

mod entrega;
mod payload;
mod redaccion;
#[cfg(test)]
mod tests;

pub use redaccion::redactar_evento;
use redaccion::{frames_de_backtrace, recortar, sin_internos_de_panico};
