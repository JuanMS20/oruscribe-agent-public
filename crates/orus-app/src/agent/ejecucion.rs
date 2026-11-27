use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::Utc;
use orus_agent::{CancelToken, costo_estimado};
use orus_core::Message;
use orus_harness::{sessions, sessions::Session};
use serde_json::json;

use crate::sync::lock;

use super::historial::{recortar_historial, reiniciar, sesion_actual};
use super::informe::{AtrapaPanico, Fin, error_del_turno, reporte_del_fin, ultimas_herramientas};
use super::{Agent, AgentError, Emisor, PLAZO_DE_GRACIA, Turno};

/// Suelta el turno aunque el runner entre en pánico: sin esto `busy` queda en
/// true para siempre y todo envío responde 409 hasta reiniciar.
struct LiberaTurno<'a> {
    agente: &'a Agent,
    generacion: u64,
}

impl Drop for LiberaTurno<'_> {
    fn drop(&mut self) {
        let mut estado = lock(&self.agente.estado);
        if estado.generation == self.generacion {
            estado.busy = false;
            estado.cancel = None;
        }
    }
}

/// Lo que `preparar` dejó listo: el turno ya tomó el agente y el estado ya
/// tiene el mensaje. Es propiedad porque `empezar` lo mueve a otra tarea.
pub(super) struct Preparado {
    turno: Turno,
    pub(super) sesion: Session,
    generacion: u64,
    cancel: CancelToken,
    tasa_in: f64,
    tasa_out: f64,
    uso: Arc<Mutex<(i64, i64)>>,
    emitir: Emisor,
}

impl Agent {
    /// Toma el agente y deja el turno listo para correr. El chequeo de
    /// `busy||setup` y la marca de ocupado ocurren bajo el mismo candado: dos
    /// envíos simultáneos no pueden pasar los dos.
    pub(super) fn preparar(&self, texto: &str, mut turno: Turno) -> Result<Preparado, AgentError> {
        let hay_imagenes = !turno.imagenes.is_empty();
        let mensaje;
        let tasa_in = turno.cost_input_per_mtok;
        let tasa_out = turno.cost_output_per_mtok;
        let (generacion, cancel, sesion) = {
            let mut estado = lock(&self.estado);
            if estado.busy || estado.setup {
                return Err(AgentError::Busy);
            }
            mensaje = Self::validar_mensaje_con_imagenes(texto, hay_imagenes)?.to_owned();
            let antes = estado.clone();
            if estado.conversation_id.is_empty() {
                estado.conversation_id = self.conversations.new_id();
                estado.created = Some(Utc::now());
                estado.tokens_in = 0;
                estado.tokens_out = 0;
                estado.cost_usd = 0.0;
            }
            estado.history.push(Message {
                role: "user".to_owned(),
                content: mensaje.clone(),
                images: hay_imagenes.then(|| turno.imagenes.clone()),
                ..Message::default()
            });
            estado.busy = true;
            estado.error.clear();
            estado.draft.clear();
            estado.model = turno.modelo.clone();
            let cancel = CancelToken::new();
            estado.cancel = Some(cancel.clone());
            let mut sesion = Session {
                version: sessions::VERSION,
                id: estado.conversation_id.clone(),
                owner_id: String::new(),
                org_slug: String::new(),
                title: sessions::title(&estado.history),
                model: estado.model.clone(),
                created: estado.created.unwrap_or_else(Utc::now),
                updated: Utc::now(),
                messages: estado.history.clone(),
                tokens_in: estado.tokens_in,
                tokens_out: estado.tokens_out,
                cost_usd: estado.cost_usd,
                cwd: String::new(),
            };
            if !self.borrada(&sesion.id)
                && let Err(error) = self.conversations.save(&mut sesion)
            {
                *estado = antes;
                return Err(AgentError::Save(error.to_string()));
            }
            (estado.generation, cancel, sesion)
        };
        turno.mensaje = mensaje;
        let uso = Arc::new(Mutex::new((0i64, 0i64)));
        let emitir = self.emisor(generacion, Arc::clone(&uso));
        Ok(Preparado {
            turno,
            sesion,
            generacion,
            cancel,
            tasa_in,
            tasa_out,
            uso,
            emitir,
        })
    }

    /// Corre un turno que ya tomó el agente.
    async fn correr(&self, preparado: Preparado) -> Result<(), AgentError> {
        let Preparado {
            turno,
            mut sesion,
            generacion,
            cancel,
            tasa_in,
            tasa_out,
            uso,
            emitir,
        } = preparado;
        let _libera = LiberaTurno {
            agente: self,
            generacion,
        };
        let proveedor = if turno.cerebro { "org" } else { "propio" };
        let modelo = turno.modelo.clone();
        let inicio = Instant::now();
        self.miga(
            "agent.turn",
            &format!(
                "inicio modelo={modelo} modo={} proveedor={proveedor}",
                turno.modo
            ),
        );
        let vencidas_antes = self.approvals.vencidas();
        // El bloque suelta el préstamo mutable de `sesion` antes de leer los
        // mensajes: `tokio::time::timeout` descartaría el futuro al vencer y
        // con él lo parcial.
        let fin = {
            // #95: el pánico del runner no se traga: se vuelve error visible
            // y el guardado de abajo sigue ocurriendo con lo que haya.
            let carrera = AtrapaPanico(self.runner.run(turno, &mut sesion, cancel.clone(), emitir));
            tokio::pin!(carrera);
            tokio::select! {
                resultado = &mut carrera => match resultado {
                    Ok(resultado) => Fin::Turno(resultado),
                    Err(panico) => Fin::Panico(panico),
                },
                () = tokio::time::sleep(self.turn_timeout) => {
                    let esperando_aprobacion = !self.approvals.pending().is_empty();
                    cancel.cancelar();
                    // Margen para que el runner devuelva `sesion.messages` con
                    // lo parcial. Si no termina, se descarta el futuro y el
                    // turno sigue siendo un tiempo agotado.
                    let _ = tokio::time::timeout(PLAZO_DE_GRACIA, &mut carrera).await;
                    Fin::Tiempo { esperando_aprobacion }
                }
            }
        };
        let aprobacion_vencida = self.approvals.vencidas() > vencidas_antes;
        let reporte = reporte_del_fin(&fin, &cancel, aprobacion_vencida);
        let error_turno = error_del_turno(fin, &cancel, aprobacion_vencida);
        let (prompt, completion) = {
            let uso = lock(&uso);
            *uso
        };
        let transcurrido_ms = u64::try_from(inicio.elapsed().as_millis()).unwrap_or(u64::MAX);
        match (&reporte, &error_turno) {
            (Some(reporte), _) => {
                let extra = {
                    let estado = lock(&self.estado);
                    json!({
                        "kind": reporte.kind,
                        "status": reporte.status,
                        "provider": proveedor,
                        "model": modelo,
                        "steps": estado.steps.len(),
                        "last_tools": ultimas_herramientas(&estado.steps),
                        "history": estado.history.len(),
                        "usage_in": prompt,
                        "usage_out": completion,
                        "elapsed_ms": transcurrido_ms,
                    })
                };
                self.miga(
                    "agent.turn",
                    &format!("falló ({}) tras {transcurrido_ms} ms", reporte.kind),
                );
                if let Some(telemetry) = &self.telemetry {
                    telemetry.report(reporte.categoria, reporte.nivel, &reporte.mensaje, extra);
                }
            }
            (None, Some(error)) => {
                self.miga("agent.turn", &format!("terminó sin reporte: {error}"));
            }
            (None, None) => {
                self.miga("agent.turn", &format!("ok en {transcurrido_ms} ms"));
            }
        }
        let para_guardar = {
            let mut estado = lock(&self.estado);
            if estado.generation != generacion {
                let cancelado = cancel.esta_cancelado();
                drop(estado);
                return if cancelado {
                    Err(AgentError::Cancelled)
                } else {
                    Ok(())
                };
            }
            estado.history = recortar_historial(std::mem::take(&mut sesion.messages));
            estado.cost_usd += costo_estimado(prompt, completion, tasa_in, tasa_out);
            estado.cancel = None;
            estado.draft.clear();
            estado.error = error_turno
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            if self.borrada(&estado.conversation_id) {
                reiniciar(&mut estado);
                None
            } else {
                sesion_actual(&estado)
            }
        };
        if let Some(mut sesion) = para_guardar {
            if let Some(gap) = &self.save_gap {
                gap();
            }
            if let Err(error) = self.conversations.save(&mut sesion) {
                let mut estado = lock(&self.estado);
                if let Some(telemetry) = &self.telemetry {
                    telemetry.report(
                        "agent.save",
                        "error",
                        &format!("no se pudo guardar la conversación: {error}"),
                        serde_json::Value::Null,
                    );
                }
                if estado.generation == generacion {
                    let aviso = format!("no se pudo guardar la conversación: {error}");
                    estado.error = if estado.error.is_empty() {
                        aviso
                    } else {
                        format!("{} · {aviso}", estado.error)
                    };
                }
            }
            if lock(&self.estado).generation != generacion {
                let _ = self.conversations.delete_if_owned(&sesion);
            }
        }
        let vigente = {
            let mut estado = lock(&self.estado);
            if estado.generation == generacion {
                estado.busy = false;
                estado.cancel = None;
            }
            estado.generation == generacion
        };
        if vigente && let Some(on_finish) = &self.on_finish {
            on_finish(
                generacion,
                prompt.saturating_add(completion),
                error_turno.as_ref().map(ToString::to_string),
            );
        }
        match error_turno {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Manda un texto y espera el turno.
    pub async fn send(&self, texto: &str, turno: Turno) -> Result<(), AgentError> {
        let preparado = self.preparar(texto, turno)?;
        self.correr(preparado).await
    }

    /// Reserva el agente y lanza el turno sin esperarlo. La ruta responde 200
    /// solo después de que `preparar` marcó `busy` bajo el candado: si otro
    /// envío ganó, devuelve `Busy` y la ruta lo pinta 409.
    pub fn empezar(self: &Arc<Self>, texto: &str, turno: Turno) -> Result<(), AgentError> {
        self.empezar_con(texto, turno, |turno| Box::pin(async move { Ok(turno) }))
    }

    pub fn empezar_con(
        self: &Arc<Self>,
        texto: &str,
        turno: Turno,
        preparar: impl FnOnce(Turno) -> Pin<Box<dyn Future<Output = Result<Turno, AgentError>> + Send>>
        + Send
        + 'static,
    ) -> Result<(), AgentError> {
        let mut preparado = self.preparar(texto, turno)?;
        let agente = Arc::clone(self);
        tokio::spawn(async move {
            let generacion = preparado.generacion;
            let _libera = LiberaTurno {
                agente: &agente,
                generacion,
            };
            let cancel = preparado.cancel.clone();
            let resultado = tokio::select! {
                resultado = preparar(preparado.turno) => resultado,
                () = cancel.esperar() => Err(AgentError::Cancelled),
            };
            match resultado {
                Ok(turno) => {
                    preparado.turno = turno;
                    let _ = agente.correr(preparado).await;
                }
                Err(error) => agente.fallar_preparacion(generacion, error),
            }
        });
        Ok(())
    }

    fn fallar_preparacion(&self, generacion: u64, error: AgentError) {
        let texto = error.to_string();
        self.miga("agent.turn", &format!("preparación falló: {texto}"));
        if let Some(telemetry) = &self.telemetry
            && matches!(
                error,
                AgentError::Turno(_)
                    | AgentError::Save(_)
                    | AgentError::Conversaciones(_)
                    | AgentError::Sesion(_)
            )
            && !matches!(
                error,
                AgentError::Sesion(crate::sesion::SessionError::LoggedOut)
            )
        {
            telemetry.report(
                "agent.setup",
                "error",
                &texto,
                json!({ "phase": "prepare" }),
            );
        }
        let vigente = {
            let mut estado = lock(&self.estado);
            if estado.generation != generacion {
                return;
            }
            estado.error = texto.clone();
            estado.busy = false;
            estado.cancel = None;
            true
        };
        if vigente && let Some(on_finish) = &self.on_finish {
            on_finish(generacion, 0, Some(texto));
        }
    }
}
