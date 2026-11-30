//! Contrato del bucle de conversación del agente: turnos, cancelación,
//! concurrencia y guardado del historial.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orus_agent::{CancelToken, RunnerError};
use orus_app::{Agent, AgentError, ApprovalQueue, Emisor, TurnRunner, Turno};
use orus_core::{Event, Message};
use orus_harness::ErrorTurno;
use orus_harness::sessions::Session;
use tokio::sync::Notify;

use super::soporte::*;

enum Guion {
    Responder,
    EsperarCancelacion,
    EsperarCancelacionConParcial,
    Bloquear { seguir: Arc<Notify> },
}

struct RunnerFalso {
    guion: Guion,
    respuesta: String,
    uso: (u64, u64),
    empezado: Arc<Notify>,
    turnos: Mutex<Vec<String>>,
}

impl RunnerFalso {
    fn nuevo(guion: Guion, uso: (u64, u64)) -> Arc<Self> {
        Arc::new(Self {
            guion,
            respuesta: "respuesta".to_owned(),
            uso,
            empezado: Arc::new(Notify::new()),
            turnos: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl TurnRunner for RunnerFalso {
    async fn run(
        &self,
        turno: Turno,
        session: &mut Session,
        cancel: CancelToken,
        emitir: Emisor,
    ) -> Result<(), ErrorTurno> {
        self.turnos.lock().unwrap().push(turno.mensaje.clone());
        self.empezado.notify_one();
        match &self.guion {
            Guion::Responder => {
                session.messages.push(Message {
                    role: "assistant".to_owned(),
                    content: self.respuesta.clone(),
                    ..Message::default()
                });
                emitir(Event::Answer {
                    text: self.respuesta.clone(),
                });
                emitir(Event::Usage {
                    session: session.id.clone(),
                    prompt_tokens: (self.uso.0 > 0).then_some(self.uso.0),
                    completion_tokens: (self.uso.1 > 0).then_some(self.uso.1),
                    cost_usd: None,
                });
                Ok(())
            }
            Guion::EsperarCancelacion => {
                cancel.esperar().await;
                Err(ErrorTurno::Turno(RunnerError::Cancelado))
            }
            Guion::EsperarCancelacionConParcial => {
                session.messages.push(Message {
                    role: "assistant".to_owned(),
                    content: "parcial".to_owned(),
                    ..Message::default()
                });
                cancel.esperar().await;
                Err(ErrorTurno::Turno(RunnerError::Cancelado))
            }
            Guion::Bloquear { seguir } => {
                seguir.notified().await;
                session.messages.push(Message {
                    role: "assistant".to_owned(),
                    content: "viejo".to_owned(),
                    ..Message::default()
                });
                Err(ErrorTurno::Turno(RunnerError::Cancelado))
            }
        }
    }
}

fn armar(dir: &std::path::Path, runner: Arc<RunnerFalso>) -> Arc<Agent> {
    Arc::new(Agent::new(
        conversaciones(dir),
        Arc::new(ApprovalQueue::new()),
        runner,
    ))
}

#[tokio::test]
async fn send_runs_turn_and_saves() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::Responder, (0, 0));
    let agent = armar(base.path(), Arc::clone(&runner));

    agent.send("  hola  ", turno()).await.unwrap();

    assert_eq!(runner.turnos.lock().unwrap().as_slice(), ["hola"]);
    assert!(agent.created().is_some());
    assert_eq!(agent.history().len(), 2);
    assert_eq!(agent.history()[0].content, "hola");
    assert_eq!(agent.history()[1].content, "respuesta");
    assert_eq!(
        agent.steps().last().map(|paso| paso.kind.as_str()),
        Some("answer")
    );
    assert!(!agent.busy());

    let id = agent.conversation_id().expect("id de la conversación");
    let guardada = conversaciones(base.path()).load(&id).unwrap();
    assert_eq!(guardada.messages, agent.history());
    assert_eq!(guardada.title, "hola");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_rejects_second_send() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::EsperarCancelacion, (0, 0));
    let agent = armar(base.path(), Arc::clone(&runner));
    let primero = tokio::spawn({
        let agent = Arc::clone(&agent);
        async move { agent.send("uno", turno()).await }
    });
    runner.empezado.notified().await;

    assert!(matches!(
        agent.send("dos", turno()).await,
        Err(AgentError::Busy)
    ));

    agent.cancel();
    assert!(matches!(primero.await.unwrap(), Err(AgentError::Cancelled)));
    assert!(!agent.busy());
}

#[tokio::test]
async fn cancel_cancels_running_turn() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::EsperarCancelacion, (0, 0));
    let agent = armar(base.path(), Arc::clone(&runner));
    let tarea = tokio::spawn({
        let agent = Arc::clone(&agent);
        async move { agent.send("uno", turno()).await }
    });
    runner.empezado.notified().await;

    agent.cancel();

    assert!(matches!(tarea.await.unwrap(), Err(AgentError::Cancelled)));
    assert_eq!(agent.error(), "Se canceló la respuesta del agente.");
    assert!(!agent.busy());
}

#[tokio::test]
async fn tokens_and_cost_accumulate() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::Responder, (100, 50));
    let agent = armar(base.path(), Arc::clone(&runner));

    for mensaje in ["uno", "dos"] {
        let mut con_tasas = turno();
        con_tasas.cost_input_per_mtok = 1.0;
        con_tasas.cost_output_per_mtok = 2.0;
        agent.send(mensaje, con_tasas).await.unwrap();
    }

    assert_eq!(agent.tokens(), (200, 100));
    assert!((agent.cost_usd() - 0.0004).abs() < 1e-12);
}

/// #76: una generación vieja no escribe su cierre; el guardado de arranque del
/// turno, que fue vigente, sí conserva el mensaje de la persona.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_generation_does_not_write() {
    let base = tempfile::tempdir().unwrap();
    let seguir = Arc::new(Notify::new());
    let runner = RunnerFalso::nuevo(
        Guion::Bloquear {
            seguir: Arc::clone(&seguir),
        },
        (0, 0),
    );
    let agent = armar(base.path(), Arc::clone(&runner));
    let tarea = tokio::spawn({
        let agent = Arc::clone(&agent);
        async move { agent.send("uno", turno()).await }
    });
    runner.empezado.notified().await;

    let antes = agent.generation();
    agent.clear();
    assert_eq!(agent.generation(), antes + 1);
    seguir.notify_one();

    assert!(matches!(tarea.await.unwrap(), Err(AgentError::Cancelled)));
    assert!(agent.history().is_empty());
    assert!(agent.conversation_id().is_none());
    let lista = conversaciones(base.path()).list().unwrap();
    assert_eq!(lista.len(), 1, "solo el guardado de arranque puede quedar");
    let guardada = conversaciones(base.path()).load(&lista[0].id).unwrap();
    assert!(
        guardada
            .messages
            .iter()
            .any(|m| m.role == "user" && m.content == "uno"),
        "el guardado de arranque perdió el mensaje: {:?}",
        guardada.messages
    );
    assert!(
        guardada.messages.iter().all(|m| m.role != "assistant"),
        "la generación vieja escribió su cierre: {:?}",
        guardada.messages
    );
    assert!(!agent.busy());
}

#[tokio::test]
async fn timeout_saves_partial_history() {
    let base = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        conversaciones(base.path()),
        Arc::new(ApprovalQueue::new()),
        RunnerFalso::nuevo(Guion::EsperarCancelacionConParcial, (0, 0)),
    )
    .with_turn_timeout(Duration::from_millis(20));

    let resultado = agent.send("hola", turno()).await;

    assert!(matches!(resultado, Err(AgentError::TimedOut)));
    let historial = agent.history();
    assert!(
        historial.iter().any(|mensaje| mensaje.content == "parcial"),
        "el historial en memoria perdió lo parcial: {historial:?}"
    );
    let id = agent.conversation_id().expect("id de la conversación");
    let guardada = conversaciones(base.path()).load(&id).unwrap();
    assert!(
        guardada
            .messages
            .iter()
            .any(|mensaje| mensaje.content == "parcial"),
        "la conversación guardada perdió lo parcial: {:?}",
        guardada.messages
    );
    assert!(!agent.busy());
}
