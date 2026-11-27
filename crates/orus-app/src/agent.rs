//! Estado de la conversación del agente y su turno.
//!
//! Historial, pasos,
//! tokens, costo, generación y cancelación. El turno real vive en
//! `orus-harness`; acá solo se conecta (D80).

mod app;
mod ejecucion;
mod estado;
mod eventos;
mod historial;
mod imagenes;
mod informe;
mod secretos;
mod tipos;
mod turno;
mod validacion;
mod vista;

pub use app::ProveedorFn;
pub(crate) use historial::reiniciar;
pub use imagenes::normalizar_imagenes;
pub use secretos::{AgentSecrets, NoSecrets, Secrets, WakeLog};
pub(crate) use tipos::EstadoAgente;
pub use tipos::{AgentError, AgentInput, AgentStep};
pub use turno::{HarnessRunner, TurnRunner, Turno};
pub(crate) use vista::reconstruir_pasos;
pub use vista::{AgentImage, AgentMessage, AgentProbe, AgentView, JournalEntryView};

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orus_core::Event;
pub use orus_harness::Toolset;

use crate::approvals::ApprovalQueue;
use crate::conversations::Conversations;
use crate::sync::lock;
use crate::telemetria::Telemetry;

const MAX_HISTORIAL: usize = 200;
const MAX_PASOS: usize = 100;
const MAX_BORRADOR: usize = 256 << 10;
const MAX_MODELO: usize = 200;
const DURACION_TURNO: Duration = Duration::from_secs(600);
/// Margen para que el runner vuelque lo parcial cuando vence `turn_timeout`.
const PLAZO_DE_GRACIA: Duration = Duration::from_secs(5);

/// El callback de eventos que recibe cada turno.
pub type Emisor = Arc<dyn Fn(Event) + Send + Sync>;

type FinAgente = Arc<dyn Fn(u64, i64, Option<String>) + Send + Sync>;

/// El dueño único del estado de la conversación.
pub struct Agent {
    pub(crate) conversations: Conversations,
    pub(crate) approvals: Arc<ApprovalQueue>,
    pub(crate) runner: Arc<dyn TurnRunner>,
    // `Arc` para que el callback `'static` de eventos actualice el estado vivo.
    pub(crate) estado: Arc<Mutex<EstadoAgente>>,
    turn_timeout: Duration,
    on_finish: Option<FinAgente>,
    /// Barrera de prueba: se llama en el hueco entre el chequeo de `busy` y el
    /// borrado en disco de `delete_conversation`. Solo la arma el test de la
    /// carrera con el timbre.
    #[doc(hidden)]
    pub(crate) delete_gap: Option<Arc<dyn Fn() + Send + Sync>>,
    #[doc(hidden)]
    pub(crate) save_gap: Option<Arc<dyn Fn() + Send + Sync>>,
    #[doc(hidden)]
    pub(crate) open_gap: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Conversaciones borradas mientras un turno las tenía tomadas. El
    /// guardado final no debe recrearlas.
    pub(crate) borradas: Arc<Mutex<HashSet<String>>>,
    telemetry: Option<Arc<Telemetry>>,
}

impl Agent {
    /// El tope del texto de un envío.
    pub const MAX_MENSAJE: usize = 80_000;

    /// Recorta y valida el texto del envío. La ruta y
    /// `preparar` comparten este dueño para no repetir el tope ni el texto.
    /// Con imágenes, el texto puede ir vacío: solo-imagen es un turno válido.
    pub fn validar_mensaje_con_imagenes(
        texto: &str,
        hay_imagenes: bool,
    ) -> Result<&str, AgentError> {
        let mensaje = texto.trim();
        if mensaje.is_empty() && !hay_imagenes {
            return Err(AgentError::Invalid(
                "escribe un mensaje o adjunta una imagen".to_owned(),
            ));
        }
        if mensaje.chars().count() > Self::MAX_MENSAJE {
            return Err(AgentError::Invalid(format!(
                "el mensaje no puede tener más de {} caracteres",
                Self::MAX_MENSAJE
            )));
        }
        Ok(mensaje)
    }

    pub fn new(
        conversations: Conversations,
        approvals: Arc<ApprovalQueue>,
        runner: Arc<dyn TurnRunner>,
    ) -> Self {
        Self {
            conversations,
            approvals,
            runner,
            estado: Arc::new(Mutex::new(EstadoAgente::default())),
            turn_timeout: DURACION_TURNO,
            on_finish: None,
            delete_gap: None,
            save_gap: None,
            open_gap: None,
            borradas: Arc::new(Mutex::new(HashSet::new())),
            telemetry: None,
        }
    }

    /// Conecta la telemetría: los turnos fallidos se reportan con su causa y
    /// los pasos del turno quedan como migas del siguiente error.
    pub fn with_telemetry(mut self, telemetry: Arc<Telemetry>) -> Self {
        self.telemetry = Some(telemetry);
        self
    }

    fn miga(&self, categoria: &str, mensaje: &str) {
        if let Some(telemetry) = &self.telemetry {
            telemetry.breadcrumb(categoria, mensaje);
        }
    }

    /// Cambia el plazo del turno; los tests usan uno corto.
    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.turn_timeout = timeout;
        self
    }

    /// El aviso de fin de turno que usa el despertar.
    pub fn with_on_finish<F>(mut self, on_finish: F) -> Self
    where
        F: Fn(u64, i64, Option<String>) + Send + Sync + 'static,
    {
        self.on_finish = Some(Arc::new(on_finish));
        self
    }

    /// Instala la barrera de prueba del borrado. Producción nunca la arma.
    #[doc(hidden)]
    pub fn with_delete_gap<F>(mut self, gap: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.delete_gap = Some(Arc::new(gap));
        self
    }

    #[doc(hidden)]
    pub fn with_save_gap<F>(mut self, gap: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.save_gap = Some(Arc::new(gap));
        self
    }

    #[doc(hidden)]
    pub fn with_open_gap<F>(mut self, gap: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.open_gap = Some(Arc::new(gap));
        self
    }
}

/// Libera la reserva del agente al salir de `agent_undo` aunque haya error.
pub(crate) struct Reserva<'a> {
    agent: &'a Agent,
}

impl Drop for Reserva<'_> {
    fn drop(&mut self) {
        lock(&self.agent.estado).setup = false;
    }
}

#[cfg(test)]
mod tests;
