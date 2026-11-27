use chrono::Utc;
use orus_core::Message;
use orus_harness::sessions::{self, Session};

use super::vista;
use super::{AgentStep, EstadoAgente, MAX_HISTORIAL, MAX_PASOS};

pub(crate) fn reiniciar(estado: &mut EstadoAgente) {
    estado.conversation_id.clear();
    estado.created = None;
    estado.history.clear();
    estado.tokens_in = 0;
    estado.tokens_out = 0;
    estado.cost_usd = 0.0;
    estado.steps.clear();
    estado.error.clear();
    estado.draft.clear();
    estado.cancel = None;
}

pub(super) fn sesion_actual(estado: &EstadoAgente) -> Option<Session> {
    if estado.conversation_id.is_empty() || estado.history.is_empty() {
        return None;
    }
    Some(Session {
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
    })
}

/// Deja los últimos 40 mensajes; conserva el prefijo `system` y no arranca en
/// un `tool` huérfano.
pub(super) fn recortar_historial(mensajes: Vec<Message>) -> Vec<Message> {
    if mensajes.len() <= MAX_HISTORIAL {
        return mensajes;
    }
    let prefijo = mensajes
        .iter()
        .take_while(|mensaje| mensaje.role == "system")
        .count();
    let mut corte = mensajes.len() - MAX_HISTORIAL;
    if corte < prefijo {
        corte = prefijo;
    }
    while corte < mensajes.len() && mensajes[corte].role == "tool" {
        corte += 1;
    }
    let mut salida = Vec::with_capacity(prefijo + mensajes.len() - corte);
    salida.extend_from_slice(&mensajes[..prefijo]);
    salida.extend_from_slice(&mensajes[corte..]);
    salida
}

pub(super) fn agregar_paso(estado: &mut EstadoAgente, kind: &str, tool: String, text: String) {
    estado.steps.push(AgentStep {
        at: Utc::now(),
        kind: kind.to_owned(),
        tool,
        text: vista::recortar_paso(&text),
    });
    if estado.steps.len() > MAX_PASOS {
        let sobra = estado.steps.len() - MAX_PASOS;
        estado.steps.drain(..sobra);
    }
}

pub(super) fn tokens_i64(tokens: Option<u64>) -> i64 {
    tokens
        .and_then(|tokens| i64::try_from(tokens).ok())
        .unwrap_or(0)
}
