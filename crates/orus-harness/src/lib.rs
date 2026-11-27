#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Los tests sí pueden usar `unwrap` y `expect`: son la red que prueba el
// contrato, no código que atiende a una persona.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod compactar;
pub mod instructions;
pub mod mcptools;
pub mod sessions;
pub mod skills;

mod aprobaciones;
mod motor;
mod prompt;
mod turno;

pub use motor::correr_turno_real;
pub use turno::{Toolset, Turno};

use std::sync::Arc;

use orus_agent::{CancelToken, Risk, ToolError};
use orus_core::Event;
use orus_tools::journal;

/// El aviso del `start` cuando no hay sesión de Oruscribe. Es el texto que se muestra
/// cuando falta la sesión.
pub const ORG_NOTE_SIN_SESION: &str = "sin sesión de Oruscribe; uso solo las herramientas locales. Abre la app e inicia sesión para usar tareas, chat y metas.";

/// Aprobación externa de una herramienta con su riesgo. La ventana la usa como
/// único `Approve`; `None` es una herramienta sin
/// riesgo declarado. La costura es síncrona porque `ApproveFn`
/// lo es (`orus-agent/src/runner.rs:85`).
pub type ApproveRiskFn = Arc<
    dyn Fn(&orus_core::ToolCall, Option<Risk>) -> std::result::Result<bool, ToolError>
        + Send
        + Sync,
>;

/// El turno real: los datos ya resueltos por el borde más las dos costuras que
/// solo este camino necesita. `Deref` deja los accesos a los campos como antes
/// (`turno.modelo`, `turno.folders`, ...).
pub struct TurnoReal<'a> {
    pub datos: &'a Turno,
    /// Aprobación externa con el riesgo de la llamada (O5-07b). Con costura,
    /// contesta ella aunque no haya terminal; sin costura, la CLI se comporta
    /// como siempre.
    pub approve: Option<ApproveRiskFn>,
    /// Token con el que el borde corta el turno en curso. Sin token, el turno corre como antes.
    pub cancel: Option<CancelToken>,
}

impl std::ops::Deref for TurnoReal<'_> {
    type Target = Turno;

    fn deref(&self) -> &Self::Target {
        self.datos
    }
}

/// Error del turno real en la frontera del crate (R8).
#[derive(Debug, thiserror::Error)]
pub enum ErrorTurno {
    #[error("modo desconocido: {0}. Usa autonomous, ask o readonly.")]
    ModoDesconocido(String),
    #[error(transparent)]
    Proveedor(#[from] orus_agent::ProviderError),
    #[error(transparent)]
    Herramientas(#[from] orus_tools::localtools::Error),
    #[error(transparent)]
    Turno(#[from] orus_agent::RunnerError),
    #[error(transparent)]
    Instrucciones(#[from] instructions::InstructionsError),
    /// `journal.Open` falla antes de armar las herramientas.
    #[error("no se pudo abrir el diario de deshacer: {0}")]
    Diario(#[from] journal::Error),
    /// La respuesta llegó pero la sesión no se pudo escribir.
    #[error("la respuesta llegó pero no se pudo guardar la sesión: {0}")]
    Sesiones(#[from] sessions::SessionsError),

    /// Fallaron el turno y el guardado. Se
    /// conservan las dos fuentes para no perder el aviso de historial perdido.
    #[error("el turno falló ({turno}) y no se pudo guardar la sesión ({sesiones})")]
    TurnoYSesiones {
        turno: orus_agent::RunnerError,
        sesiones: sessions::SessionsError,
    },
}

/// El `start` del turno real. `org` viaja solo si hay herramientas de la
/// organización y `org_note` solo si hay algo que avisar.
pub fn inicio(turno: &TurnoReal<'_>, sesion: &str) -> Event {
    Event::Start {
        session: sesion.to_owned(),
        model: turno.modelo.to_owned(),
        cwd: turno.cwd.to_owned(),
        mode: turno.modo.to_owned(),
        org: (!turno.org_tools.is_empty()).then_some(true),
        org_note: (!turno.org_note.is_empty()).then(|| turno.org_note.clone()),
    }
}
