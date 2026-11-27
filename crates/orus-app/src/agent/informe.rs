use std::any::Any;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::task::{Context, Poll};

use orus_agent::{CancelToken, ProviderError, RunnerError};
use orus_harness::ErrorTurno;

use crate::approvals::APROBACION_VENCIDA;

use super::{AgentError, AgentStep};

pub(super) enum Fin {
    Turno(Result<(), ErrorTurno>),
    Tiempo { esperando_aprobacion: bool },
    Panico(String),
}

/// Lo que se manda a telemetría cuando un turno falla por una causa que la
/// persona no provocó (cancelar o dejar vencer una aprobación no cuentan).
pub(super) struct ReporteTurno {
    pub(super) categoria: &'static str,
    pub(super) nivel: &'static str,
    pub(super) kind: &'static str,
    pub(super) status: Option<u16>,
    pub(super) mensaje: String,
}

pub(super) fn reporte_de_proveedor(error: &ProviderError, mensaje: String) -> ReporteTurno {
    let kind = match error.status {
        401 | 403 => "auth",
        429 => "rate_limit",
        500.. => "server",
        _ if error.es_sin_respuesta() => "empty_response",
        _ if error.source.is_some() => "transport",
        0 => "local",
        _ => "client",
    };
    ReporteTurno {
        categoria: "agent.chat",
        nivel: "error",
        kind,
        status: (error.status != 0).then_some(error.status),
        mensaje,
    }
}

pub(super) fn reporte_del_error(error: &ErrorTurno) -> Option<ReporteTurno> {
    let simple = |categoria, nivel, kind| {
        Some(ReporteTurno {
            categoria,
            nivel,
            kind,
            status: None,
            mensaje: error.to_string(),
        })
    };
    match error {
        ErrorTurno::Proveedor(proveedor)
        | ErrorTurno::Turno(RunnerError::Proveedor(proveedor))
        | ErrorTurno::TurnoYSesiones {
            turno: RunnerError::Proveedor(proveedor),
            ..
        } => Some(reporte_de_proveedor(proveedor, error.to_string())),
        ErrorTurno::Turno(RunnerError::Cancelado) => None,
        ErrorTurno::Turno(
            RunnerError::TopeDePasos
            | RunnerError::VentanaLlena { .. }
            | RunnerError::PresupuestoAgotado { .. },
        ) => simple("agent.limit", "warning", "limit"),
        ErrorTurno::Herramientas(_) => simple("agent.tools", "error", "tools"),
        ErrorTurno::Sesiones(_) | ErrorTurno::TurnoYSesiones { .. } | ErrorTurno::Diario(_) => {
            simple("agent.session", "error", "session")
        }
        ErrorTurno::Instrucciones(_) | ErrorTurno::ModoDesconocido(_) => {
            simple("agent.setup", "error", "setup")
        }
    }
}

pub(super) fn reporte_del_fin(
    fin: &Fin,
    cancel: &CancelToken,
    aprobacion_vencida: bool,
) -> Option<ReporteTurno> {
    if aprobacion_vencida {
        return None;
    }
    match fin {
        Fin::Panico(panico) => Some(ReporteTurno {
            categoria: "agent.panic",
            nivel: "error",
            kind: "panic",
            status: None,
            mensaje: format!("el turno entró en pánico: {panico}"),
        }),
        Fin::Tiempo {
            esperando_aprobacion: true,
        } => None,
        Fin::Tiempo { .. } => Some(ReporteTurno {
            categoria: "agent.timeout",
            nivel: "error",
            kind: "timeout",
            status: None,
            mensaje: "el turno del agente superó su plazo".to_owned(),
        }),
        Fin::Turno(Ok(())) => None,
        Fin::Turno(Err(_)) if cancel.esta_cancelado() => None,
        Fin::Turno(Err(error)) => reporte_del_error(error),
    }
}

pub(super) fn ultimas_herramientas(pasos: &[AgentStep]) -> Vec<&str> {
    let mut nombres: Vec<&str> = pasos
        .iter()
        .rev()
        .filter(|paso| paso.kind == "tool_call")
        .take(5)
        .map(|paso| paso.tool.as_str())
        .collect();
    nombres.reverse();
    nombres
}

pub(super) fn error_del_turno(
    fin: Fin,
    cancel: &CancelToken,
    aprobacion_vencida: bool,
) -> Option<AgentError> {
    match fin {
        // El pánico gana: es el fallo real del turno (#95).
        Fin::Panico(panico) => Some(AgentError::Turno(format!(
            "el turno entró en pánico: {panico}"
        ))),
        // Si el turno vence esperando una tarjeta sin respuesta, el error
        // nombra la aprobación, no al agente (#95).
        Fin::Tiempo {
            esperando_aprobacion,
        } => Some(if esperando_aprobacion || aprobacion_vencida {
            AgentError::Turno(APROBACION_VENCIDA.to_owned())
        } else {
            AgentError::TimedOut
        }),
        Fin::Turno(Ok(())) => {
            if aprobacion_vencida {
                Some(AgentError::Turno(APROBACION_VENCIDA.to_owned()))
            } else {
                cancel.esta_cancelado().then_some(AgentError::Cancelled)
            }
        }
        Fin::Turno(Err(error)) => Some(if aprobacion_vencida {
            AgentError::Turno(APROBACION_VENCIDA.to_owned())
        } else if cancel.esta_cancelado() {
            AgentError::Cancelled
        } else {
            match &error {
                ErrorTurno::Turno(RunnerError::Cancelado) => AgentError::Cancelled,
                _ => AgentError::Turno(error.to_string()),
            }
        }),
    }
}

/// Envuelve el futuro del runner para que un pánico no se trague: el unwind
/// se convierte en un error visible y el guardado del turno sigue ocurriendo
/// (#95). Tras el pánico el futuro no se vuelve a poller.
pub(super) struct AtrapaPanico<F>(pub(super) F);

impl<F: Future> Future for AtrapaPanico<F> {
    type Output = Result<F::Output, String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: proyección pin: el futuro interno queda pineado en el sitio
        // y nunca se mueve fuera de esta envoltura.
        let futuro = unsafe { self.map_unchecked_mut(|envoltura| &mut envoltura.0) };
        match std::panic::catch_unwind(AssertUnwindSafe(|| futuro.poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(valor)) => Poll::Ready(Ok(valor)),
            Err(payload) => Poll::Ready(Err(texto_de_panico(payload.as_ref()))),
        }
    }
}

pub(super) fn texto_de_panico(payload: &(dyn Any + Send)) -> String {
    if let Some(texto) = payload.downcast_ref::<&str>() {
        (*texto).to_owned()
    } else if let Some(texto) = payload.downcast_ref::<String>() {
        texto.clone()
    } else {
        "pánico sin mensaje".to_owned()
    }
}
