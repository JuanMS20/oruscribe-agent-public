use std::sync::Arc;

use chrono::{DateTime, Utc};
use orus_core::{Image, Message};

use crate::approvals::ApprovalQueue;
use crate::sync::lock;

use super::historial::{reiniciar, sesion_actual};
use super::{Agent, AgentError, AgentStep, Reserva};

impl Agent {
    /// Corta el turno en curso.
    pub fn cancel(&self) {
        let cancel = lock(&self.estado).cancel.clone();
        if let Some(cancel) = cancel {
            cancel.cancelar();
        }
    }

    /// Cierre de sesión: corta, sube la generación y borra todo
    pub fn clear(&self) {
        {
            let mut estado = lock(&self.estado);
            if let Some(cancel) = &estado.cancel {
                cancel.cancelar();
            }
            estado.generation = estado.generation.wrapping_add(1);
            estado.busy = false;
            reiniciar(&mut estado);
        }
        self.approvals.cancel_all();
    }

    /// Borra la conversación sin tocar la generación.
    pub fn reset(&self) -> Result<(), AgentError> {
        let mut estado = lock(&self.estado);
        if estado.busy {
            return Err(AgentError::Busy);
        }
        reiniciar(&mut estado);
        Ok(())
    }

    /// Reinicia solo si no arrancó un turno mientras se borraba en disco. El
    /// primer chequeo de `busy` de `delete_conversation` no basta: suelta el
    /// candado, y el timbre puede tomar el agente en ese hueco.
    pub(crate) fn reset_sin_chequeo(&self) {
        let mut estado = lock(&self.estado);
        if estado.busy {
            return;
        }
        reiniciar(&mut estado);
    }

    /// Reinicia solo si la conversación abierta sigue siendo `id` y ningún
    /// turno la tomó mientras se borraba. El candado se toma una vez para que
    /// un `open` o un `empezar` no se cuelen entre la comparación y el reinicio
    pub(crate) fn reset_if_current(&self, id: &str) {
        let mut estado = lock(&self.estado);
        if estado.busy {
            return;
        }
        if estado.conversation_id == id {
            reiniciar(&mut estado);
        }
    }

    /// Toma el agente para una operación exclusiva, como deshacer. `send` la
    /// respeta y devuelve `Busy`; el `Drop` de [`Reserva`] la suelta.
    pub(crate) fn reservar(&self) -> Result<Reserva<'_>, AgentError> {
        let mut estado = lock(&self.estado);
        if estado.busy || estado.setup {
            return Err(AgentError::Busy);
        }
        estado.setup = true;
        Ok(Reserva { agent: self })
    }

    /// Guarda la foto actual; sin id o historial no hay nada que guardar
    pub fn save(&self) -> Result<(), AgentError> {
        let mut sesion = {
            let estado = lock(&self.estado);
            if self.borrada(&estado.conversation_id) {
                None
            } else {
                sesion_actual(&estado)
            }
        };
        match sesion.as_mut() {
            Some(sesion) => self
                .conversations
                .save(sesion)
                .map_err(|error| AgentError::Save(error.to_string())),
            None => Ok(()),
        }
    }

    /// Una conversación borrada durante su turno no se vuelve a guardar.
    pub(crate) fn borrada(&self, id: &str) -> bool {
        !id.is_empty() && lock(&self.borradas).contains(id)
    }

    pub fn busy(&self) -> bool {
        lock(&self.estado).busy
    }

    /// `busy || setup`: una reserva exclusiva también cuenta como ejecución en
    /// curso. La ruta de envío lo mira antes de pedir red.
    pub fn ocupado(&self) -> bool {
        let estado = lock(&self.estado);
        estado.busy || estado.setup
    }

    pub fn history(&self) -> Vec<Message> {
        lock(&self.estado).history.clone()
    }

    /// El historial que consume la vista en cada sondeo. Costura propia para
    /// no clonar el base64 completo de las imágenes que ya tienen miniatura
    /// (#95); `history` conserva el archivo completo para el proveedor.
    pub(crate) fn history_vista(&self) -> Vec<Message> {
        let estado = lock(&self.estado);
        estado
            .history
            .iter()
            .map(|mensaje| Message {
                role: mensaje.role.clone(),
                content: mensaje.content.clone(),
                images: mensaje.images.as_ref().map(|imagenes| {
                    imagenes
                        .iter()
                        .map(|imagen| Image {
                            // Con miniatura, la ventana pinta la miniatura:
                            // el base64 completo no se clona en cada sondeo.
                            data: if imagen.preview.is_empty() {
                                imagen.data.clone()
                            } else {
                                String::new()
                            },
                            mime: imagen.mime.clone(),
                            preview: imagen.preview.clone(),
                        })
                        .collect()
                }),
                tool_calls: mensaje.tool_calls.clone(),
                tool_call_id: mensaje.tool_call_id.clone(),
            })
            .collect()
    }

    pub fn steps(&self) -> Vec<AgentStep> {
        lock(&self.estado).steps.clone()
    }

    pub fn tokens(&self) -> (i64, i64) {
        let estado = lock(&self.estado);
        (estado.tokens_in, estado.tokens_out)
    }

    pub fn cost_usd(&self) -> f64 {
        lock(&self.estado).cost_usd
    }

    pub fn error(&self) -> String {
        lock(&self.estado).error.clone()
    }

    pub fn draft(&self) -> String {
        lock(&self.estado).draft.clone()
    }

    pub fn conversation_id(&self) -> Option<String> {
        let estado = lock(&self.estado);
        if estado.conversation_id.is_empty() {
            None
        } else {
            Some(estado.conversation_id.clone())
        }
    }

    pub fn created(&self) -> Option<DateTime<Utc>> {
        lock(&self.estado).created
    }

    pub fn generation(&self) -> u64 {
        lock(&self.estado).generation
    }

    pub fn approvals(&self) -> Arc<ApprovalQueue> {
        Arc::clone(&self.approvals)
    }
}
