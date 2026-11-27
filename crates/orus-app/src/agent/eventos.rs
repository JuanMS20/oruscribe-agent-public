use std::sync::{Arc, Mutex};

use orus_core::Event;

use crate::sync::lock;

use super::historial::{agregar_paso, tokens_i64};
use super::{Agent, Emisor, MAX_BORRADOR};

impl Agent {
    pub(super) fn emisor(&self, generacion: u64, uso: Arc<Mutex<(i64, i64)>>) -> Emisor {
        let estado = Arc::clone(&self.estado);
        let telemetry = self.telemetry.clone();
        Arc::new(move |evento| {
            let mut estado = lock(&estado);
            if estado.generation != generacion {
                return;
            }
            let miga = |texto: String| {
                if let Some(telemetry) = &telemetry {
                    telemetry.breadcrumb("agent.tool", &texto);
                }
            };
            match evento {
                Event::Delta { text } => {
                    if estado.draft.len() < MAX_BORRADOR {
                        estado.draft.push_str(&text);
                    }
                }
                Event::Answer { text } => {
                    estado.draft.clear();
                    agregar_paso(&mut estado, "answer", String::new(), text);
                }
                Event::ToolCall { tool, args } => {
                    miga(format!("{tool} solicitada"));
                    agregar_paso(&mut estado, "tool_call", tool, args);
                }
                Event::ToolResult { tool, text } => {
                    miga(format!(
                        "{tool} respondió ({} caracteres)",
                        text.chars().count()
                    ));
                    agregar_paso(&mut estado, "tool_result", tool, text);
                }
                Event::Denied { tool } => {
                    miga(format!("{tool} denegada"));
                    agregar_paso(&mut estado, "denied", tool, String::new());
                }
                Event::Usage {
                    prompt_tokens,
                    completion_tokens,
                    ..
                } => {
                    let prompt = tokens_i64(prompt_tokens);
                    let completion = tokens_i64(completion_tokens);
                    estado.tokens_in = estado.tokens_in.saturating_add(prompt);
                    estado.tokens_out = estado.tokens_out.saturating_add(completion);
                    let mut uso = lock(&uso);
                    uso.0 = uso.0.saturating_add(prompt);
                    uso.1 = uso.1.saturating_add(completion);
                }
                Event::Start { .. } | Event::Done { .. } | Event::Error { .. } => {}
            }
        })
    }
}
