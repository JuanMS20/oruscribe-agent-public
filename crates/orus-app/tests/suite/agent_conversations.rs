//! Contrato de las conversaciones: aislamiento por dueño/organización,
//! migración del formato viejo y apertura/borrado desde el agente.
//!
//! Cada prueba usa carpetas temporales; nunca el directorio real de la
//! persona.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use orus_agent::{CancelToken, Risk, RunnerError};
use orus_app::{
    Agent, AgentError, ApprovalError, ApprovalQueue, Conversations, Emisor, TurnRunner, Turno,
};
use orus_core::{Event, ToolCall};
use orus_harness::ErrorTurno;
use orus_harness::sessions::{SessionsError, VERSION};
use serde_json::Value;
use tokio::sync::Notify;

use super::soporte::*;

fn fecha(texto: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(texto)
        .unwrap()
        .with_timezone(&Utc)
}

enum Guion {
    Responder,
    FallaConPaso,
    EsperarCancelacion,
    Panico,
}

struct RunnerFalso {
    guion: Guion,
    respuesta: String,
    uso: (u64, u64),
    empezado: Arc<Notify>,
    terminado: Arc<Notify>,
}

impl RunnerFalso {
    fn nuevo(guion: Guion, uso: (u64, u64)) -> Arc<Self> {
        Arc::new(Self {
            guion,
            respuesta: "respuesta".to_owned(),
            uso,
            empezado: Arc::new(Notify::new()),
            terminado: Arc::new(Notify::new()),
        })
    }
}

#[async_trait]
impl TurnRunner for RunnerFalso {
    async fn run(
        &self,
        _: Turno,
        session: &mut orus_harness::sessions::Session,
        cancel: CancelToken,
        emitir: Emisor,
    ) -> Result<(), ErrorTurno> {
        self.empezado.notify_one();
        let resultado = match self.guion {
            Guion::Responder => {
                session.messages.push(mensaje("assistant", &self.respuesta));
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
            Guion::FallaConPaso => {
                session.messages.push(mensaje("assistant", "parcial"));
                emitir(Event::ToolCall {
                    tool: "local_read_file".to_owned(),
                    args: "{}".to_owned(),
                });
                Err(ErrorTurno::Turno(RunnerError::TopeDePasos))
            }
            Guion::EsperarCancelacion => {
                cancel.esperar().await;
                Err(ErrorTurno::Turno(RunnerError::Cancelado))
            }
            Guion::Panico => panic!("fallo simulado del runner"),
        };
        self.terminado.notify_one();
        resultado
    }
}

fn armar(dir: &Path, runner: Arc<RunnerFalso>) -> Arc<Agent> {
    Arc::new(Agent::new(
        conversaciones(dir),
        Arc::new(ApprovalQueue::new()),
        runner,
    ))
}

// ------------------------------------------------------------------
// Almacén: aislamiento, migración y listado.
// ------------------------------------------------------------------

#[test]
#[serial_test::serial]
fn scoped_store_denies_access_until_identity_is_bound() {
    let dir = tempfile::tempdir().unwrap();
    temp_env::with_var("ORUSCRIBE_DATA_DIR", Some(dir.path()), || {
        let conv = Conversations::new();
        let mut sesion = sesion("1", "sin ámbito");
        assert!(matches!(conv.list(), Err(SessionsError::ScopeRequired)));
        assert!(matches!(conv.load("1"), Err(SessionsError::ScopeRequired)));
        assert!(matches!(
            conv.save(&mut sesion),
            Err(SessionsError::ScopeRequired)
        ));
        assert!(matches!(
            conv.delete("1"),
            Err(SessionsError::ScopeRequired)
        ));
    });
}

#[test]
fn bind_migrates_legacy_by_move_without_rewriting() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-123.json");
    let original = br#"{
      "version": 1,
      "id": "123",
      "title": "legacy",
      "created": "2026-01-01T00:00:00Z",
      "updated": "2026-01-01T00:00:00Z",
      "messages": []
    }"#;
    fs::write(&ruta, original).unwrap();
    let conv = conversaciones(dir.path());

    assert!(conv.bind("usuario-a", "org-a").unwrap());

    assert!(
        !ruta.exists(),
        "el archivo antiguo sigue en la carpeta global"
    );
    let destino = conv.current_store().path("123").unwrap();
    assert_eq!(
        fs::read(destino).unwrap(),
        original,
        "se reescribió el archivo"
    );
    assert_eq!(conv.list().unwrap().len(), 1);
    assert_eq!(conv.load("123").unwrap().title, "legacy");
}

#[test]
fn bind_collision_preserves_both_files_and_does_not_partially_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversaciones(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let destino = conv.current_store().path("1").unwrap();
    fs::write(&destino, b"destino").unwrap();
    conv.unbind();
    fs::write(dir.path().join("c-1.json"), b"legacy").unwrap();
    fs::write(dir.path().join("c-2.json"), b"otra").unwrap();

    assert!(conv.bind("usuario-a", "org-a").is_err());

    assert_eq!(fs::read(&destino).unwrap(), b"destino");
    assert_eq!(fs::read(dir.path().join("c-1.json")).unwrap(), b"legacy");
    assert_eq!(
        fs::read(dir.path().join("c-2.json")).unwrap(),
        b"otra",
        "una colisión provocó una migración parcial"
    );
}

#[test]
fn scope_separates_users_and_organizations_for_list_open_delete_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversaciones(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let mut propia = sesion("1", "secreta");
    conv.save(&mut propia).unwrap();
    assert_eq!(propia.owner_id, "usuario-a");
    assert_eq!(propia.org_slug, "org-a");

    for (usuario, org) in [("usuario-b", "org-a"), ("usuario-a", "org-b")] {
        assert!(conv.bind(usuario, org).unwrap());
        assert!(
            conv.list().unwrap().is_empty(),
            "{usuario}/{org} ve historial ajeno"
        );
        assert!(
            conv.load("1").is_err(),
            "{usuario}/{org} abre historial ajeno"
        );
        conv.delete("1").unwrap();
        assert!(
            matches!(conv.save(&mut propia), Err(SessionsError::OwnerMismatch)),
            "{usuario}/{org} guarda una sesión ajena"
        );
    }

    assert!(conv.bind("usuario-a", "org-a").unwrap());
    assert!(!conv.bind("usuario-a", "org-a").unwrap());
    assert_eq!(
        conv.list().unwrap().len(),
        1,
        "el dueño perdió su historial"
    );
    assert_eq!(conv.load("1").unwrap().title, "secreta");
}

#[test]
fn explicit_owner_mismatch_cannot_be_listed_opened_saved_or_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversaciones(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let mut ajena = sesion("2", "ajena");
    ajena.owner_id = "usuario-b".to_owned();
    ajena.org_slug = "org-a".to_owned();
    conv.current_store().save(Some(&mut ajena)).unwrap();

    assert!(conv.list().unwrap().is_empty());
    assert!(matches!(conv.load("2"), Err(SessionsError::OwnerMismatch)));
    assert!(matches!(
        conv.save(&mut ajena),
        Err(SessionsError::OwnerMismatch)
    ));
    assert!(matches!(
        conv.delete("2"),
        Err(SessionsError::OwnerMismatch)
    ));
    conv.clear().unwrap();
    assert!(
        conv.current_store().path("2").unwrap().exists(),
        "borrar todas eliminó una sesión con propietario ajeno"
    );
}

#[test]
fn borrar_una_o_todas_quita_solo_lo_pedido() {
    let dir = tempfile::tempdir().unwrap();
    escribir_sesion(dir.path(), "1", "uno", "2026-11-11T10:00:00Z");
    escribir_sesion(dir.path(), "2", "dos", "2026-11-11T11:00:00Z");
    escribir_sesion(dir.path(), "3", "tres", "2026-11-11T12:00:00Z");
    let ajeno = dir.path().join("nota.txt");
    fs::write(&ajeno, b"no tocar").unwrap();
    let conv = conversaciones(dir.path());

    conv.delete("2").unwrap();
    let ids: Vec<String> = conv
        .list()
        .unwrap()
        .into_iter()
        .map(|info| info.id)
        .collect();
    assert_eq!(ids, ["3", "1"], "el listado no va de más nueva a más vieja");
    assert!(conv.load("2").is_err(), "la conversación borrada se carga");
    assert!(conv.load("1").is_ok(), "se borró una conversación de más");

    conv.delete("").unwrap();
    assert!(conv.list().unwrap().is_empty());
    assert!(!dir.path().join("c-1.json").exists());
    assert!(!dir.path().join("c-3.json").exists());
    assert!(ajeno.exists(), "delete(\"\") borró un archivo ajeno");
}

#[test]
fn migrates_legacy_file() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-123.json");
    let legacy = format!(
        r#"{{"id":"123","title":"hola","at":"2026-11-11T10:00:00Z","messages":[{}],"tokens_in":3,"tokens_out":4}}"#,
        r#"{"Role":"user","Content":"hola","Images":null,"ToolCalls":null,"ToolCallID":""}"#
    );
    fs::write(&ruta, legacy).unwrap();
    let conv = conversaciones(dir.path());

    let lista = conv.list().unwrap();
    assert_eq!(lista.len(), 1);
    assert_eq!(lista[0].id, "123");
    assert_eq!(lista[0].title, "hola");
    assert_eq!(lista[0].messages, 1);

    let cargada = conv.load("123").unwrap();
    assert_eq!(cargada.version, VERSION);
    assert_eq!(cargada.created, fecha("2026-11-11T10:00:00Z"));
    assert_eq!((cargada.tokens_in, cargada.tokens_out), (3, 4));
    assert_eq!(cargada.messages.len(), 1);

    let migrado: Value = serde_json::from_slice(&fs::read(&ruta).unwrap()).unwrap();
    assert_eq!(migrado["version"], VERSION);
    assert!(
        migrado.get("at").is_none(),
        "el archivo conserva el campo viejo"
    );

    // Idempotente: la segunda pasada no reescribe nada.
    let antes = fs::read(&ruta).unwrap();
    conv.migrate();
    assert_eq!(fs::read(&ruta).unwrap(), antes);
}

#[test]
fn leaves_versioned_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-77.json");
    let original = br#"{"version":99,"id":"77","title":"futuro","created":"2026-11-11T10:00:00Z","updated":"2026-11-11T10:00:00Z","messages":[],"campo_nuevo":"no perder"}"#;
    fs::write(&ruta, original).unwrap();
    let conv = conversaciones(dir.path());

    assert!(
        conv.list().unwrap().is_empty(),
        "una versión futura no se lista"
    );
    assert_eq!(
        fs::read(&ruta).unwrap(),
        original,
        "migrate reescribió un archivo versionado"
    );
}

/// Una conversación ilegible (vieja que no migra o actual con campos rotos)
/// sigue en la lista en vez de desaparecer en silencio.
#[test]
fn las_conversaciones_ilegibles_siguen_en_la_lista() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    fs::write(
        dir.path().join("c-77.json"),
        br#"{"id":"77","title":"vieja","at":"2026-01-01T00:00:00Z","messages":[{"Role":"user","Content":"hola","Images":null,"ToolCalls":null,"ToolCallID":123}]}"#,
    )
    .expect("archivo viejo");
    fs::write(
        dir.path().join("c-78.json"),
        br#"{"version":1,"id":"78","title":"rota","created":"2026-01-01T00:00:00Z","updated":"2026-01-01T00:00:00Z","messages":"no es una lista"}"#,
    )
    .expect("archivo con campos rotos");
    escribir_sesion(dir.path(), "79", "Buena", "2026-01-02T00:00:00Z");

    let lista = conversaciones(dir.path()).list().expect("listar");
    let ids: Vec<&str> = lista.iter().map(|c| c.id.as_str()).collect();
    assert!(ids.contains(&"79"), "falta la buena: {ids:?}");
    for id in ["77", "78"] {
        let rota = lista
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("la ilegible {id} desapareció: {ids:?}"));
        assert_eq!(rota.title, "Conversación ilegible");
    }
}

// ------------------------------------------------------------------
// Agente: abrir, borrar y guardar conversaciones.
// ------------------------------------------------------------------

#[tokio::test]
async fn open_loads_history() {
    let base = tempfile::tempdir().unwrap();
    let store = conversaciones(base.path());
    let creada = Utc::now() - ChronoDuration::seconds(120);
    let mensajes = vec![mensaje("user", "vieja"), mensaje("assistant", "guardada")];
    guardar(&store, "101", mensajes.clone(), (321, 45), 0.25, creada);

    // Una corrida fallida deja pasos y error: abrir otra los debe limpiar.
    let agent = armar(base.path(), RunnerFalso::nuevo(Guion::FallaConPaso, (0, 0)));
    assert!(agent.send("nueva", turno()).await.is_err());
    assert!(!agent.steps().is_empty());
    assert!(!agent.error().is_empty());

    agent.open_conversation("101").unwrap();

    assert_eq!(agent.conversation_id().as_deref(), Some("101"));
    assert_eq!(agent.history(), mensajes);
    assert_eq!(agent.tokens(), (321, 45));
    assert!((agent.cost_usd() - 0.25).abs() < 1e-12);
    assert_eq!(agent.created(), Some(creada));
    assert!(agent.steps().is_empty());
    assert_eq!(agent.error(), "");
    assert_eq!(agent.draft(), "");
}

#[tokio::test]
async fn borrar_la_actual_resetea_el_agente() {
    let base = tempfile::tempdir().unwrap();
    let store = conversaciones(base.path());
    guardar(
        &store,
        "301",
        vec![mensaje("user", "una")],
        (1, 2),
        0.1,
        Utc::now(),
    );
    let agent = armar(base.path(), RunnerFalso::nuevo(Guion::Responder, (0, 0)));

    agent.open_conversation("301").unwrap();
    agent.delete_conversation("301").unwrap();

    assert_eq!(agent.conversation_id(), None);
    assert!(agent.history().is_empty());
    assert_eq!(agent.tokens(), (0, 0));
    assert!(agent.created().is_none());
    assert!(store.list().unwrap().is_empty());
}

#[tokio::test]
async fn borrar_todas_resetea_el_agente() {
    let base = tempfile::tempdir().unwrap();
    let store = conversaciones(base.path());
    guardar(
        &store,
        "301",
        vec![mensaje("user", "una")],
        (1, 2),
        0.1,
        Utc::now(),
    );
    guardar(
        &store,
        "302",
        vec![mensaje("user", "otra")],
        (3, 4),
        0.2,
        Utc::now(),
    );
    let agent = armar(base.path(), RunnerFalso::nuevo(Guion::Responder, (0, 0)));

    agent.open_conversation("301").unwrap();
    agent.delete_conversation("").unwrap();

    assert_eq!(agent.conversation_id(), None);
    assert!(agent.history().is_empty());
    assert_eq!(agent.tokens(), (0, 0));
    assert!(agent.created().is_none());
    assert!(store.list().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_busy_rejects() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::EsperarCancelacion, (0, 0));
    let agent = armar(base.path(), Arc::clone(&runner));
    let tarea = tokio::spawn({
        let agent = Arc::clone(&agent);
        async move { agent.send("uno", turno()).await }
    });
    runner.empezado.notified().await;
    let id = agent.conversation_id().expect("id de la conversación");

    assert!(matches!(
        agent.delete_conversation(&id),
        Err(AgentError::Busy)
    ));
    assert!(matches!(
        agent.delete_conversation(""),
        Err(AgentError::Busy)
    ));

    agent.cancel();
    assert!(matches!(tarea.await.unwrap(), Err(AgentError::Cancelled)));
    assert_eq!(conversaciones(base.path()).list().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn borrar_no_pisa_el_turno_del_timbre() {
    let base = tempfile::tempdir().unwrap();
    let store = conversaciones(base.path());
    guardar(
        &store,
        "401",
        vec![mensaje("user", "hola")],
        (1, 1),
        0.1,
        Utc::now(),
    );

    let runner = RunnerFalso::nuevo(Guion::EsperarCancelacion, (0, 0));
    let celda: Arc<OnceLock<Arc<Agent>>> = Arc::new(OnceLock::new());
    let agente = Arc::new(
        Agent::new(
            conversaciones(base.path()),
            Arc::new(ApprovalQueue::new()),
            runner.clone() as Arc<dyn TurnRunner>,
        )
        .with_delete_gap({
            let celda = Arc::clone(&celda);
            move || {
                let agente = celda.get().expect("el agente existe al borrar");
                agente
                    .empezar("aviso del timbre", turno())
                    .expect("el turno del timbre arranca");
            }
        }),
    );
    assert!(celda.set(Arc::clone(&agente)).is_ok());
    agente.open_conversation("401").unwrap();

    agente.delete_conversation("401").unwrap();

    assert!(agente.busy(), "el turno del timbre sigue en curso");
    assert_eq!(
        agente.conversation_id().as_deref(),
        Some("401"),
        "borrar en el hueco no le quita el id al turno que recién arrancó"
    );

    tokio::time::timeout(Duration::from_secs(10), runner.empezado.notified())
        .await
        .expect("el turno del timbre llega a correr");
    agente.cancel();
    tokio::time::timeout(Duration::from_secs(10), async {
        while agente.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("el turno suelta el agente");
    assert_eq!(
        agente.conversation_id(),
        None,
        "la conversación borrada no puede quedar abierta al terminar el turno"
    );
    assert!(
        !base.path().join("c-401.json").exists(),
        "la conversación borrada no debe volver al disco al terminar el turno"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn un_fallo_de_guardado_se_ve_aunque_el_turno_ya_tenga_error() {
    let base = tempfile::tempdir().unwrap();
    let store = conversaciones(base.path());
    guardar(
        &store,
        "403",
        vec![mensaje("user", "hola")],
        (1, 1),
        0.1,
        Utc::now(),
    );

    let runner = RunnerFalso::nuevo(Guion::FallaConPaso, (0, 0));
    let destino = base.path().join("c-403.json");
    let agente = Arc::new(
        Agent::new(
            conversaciones(base.path()),
            Arc::new(ApprovalQueue::new()),
            runner.clone() as Arc<dyn TurnRunner>,
        )
        .with_save_gap(move || {
            std::fs::remove_file(&destino).expect("había una conversación guardada");
            std::fs::create_dir(&destino).expect("el guardado final falla");
        }),
    );
    agente.open_conversation("403").unwrap();

    agente.empezar("hola", turno()).expect("el turno arranca");
    tokio::time::timeout(Duration::from_secs(10), async {
        while agente.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("el turno termina");

    assert!(
        agente.error().contains("no se pudo guardar"),
        "el fallo de disco se ocultó detrás del error del turno: {:?}",
        agente.error()
    );
}

/// #95: el pánico del runner no se traga: queda error visible, el agente no
/// se queda ocupado y lo que haya en el historial llega al disco.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn un_panico_en_el_turno_deja_error_visible_y_guarda() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::Panico, (0, 0));
    let agente = armar(base.path(), Arc::clone(&runner));

    agente.empezar("hola", turno()).expect("el turno arranca");
    tokio::time::timeout(Duration::from_secs(10), async {
        while agente.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("un pánico no puede dejar el agente ocupado para siempre");

    assert!(
        agente.error().contains("pánico"),
        "el pánico se tragó sin error visible: {:?}",
        agente.error()
    );
    let id = agente
        .conversation_id()
        .expect("la conversación sigue abierta");
    let guardada = conversaciones(base.path())
        .load(&id)
        .expect("el mensaje del usuario tiene que llegar al disco");
    assert!(
        guardada
            .messages
            .iter()
            .any(|mensaje| mensaje.role == "user" && mensaje.content == "hola"),
        "el guardado perdió el mensaje del usuario: {:?}",
        guardada.messages
    );
}

#[tokio::test]
async fn abrir_despues_del_logout_no_revive_el_historial() {
    let base = tempfile::tempdir().unwrap();
    let store = conversaciones(base.path());
    guardar(
        &store,
        "501",
        vec![mensaje("user", "vieja")],
        (1, 1),
        0.1,
        Utc::now(),
    );
    let celda: Arc<Mutex<Option<Arc<Agent>>>> = Arc::new(Mutex::new(None));
    let agente = Arc::new(
        Agent::new(
            conversaciones(base.path()),
            Arc::new(ApprovalQueue::new()),
            RunnerFalso::nuevo(Guion::Responder, (0, 0)),
        )
        .with_open_gap({
            let celda = Arc::clone(&celda);
            move || {
                let agente = celda.lock().unwrap().clone().expect("el agente existe");
                agente.clear();
            }
        }),
    );
    *celda.lock().unwrap() = Some(Arc::clone(&agente));

    let error = agente
        .open_conversation("501")
        .expect_err("el logout ocurrió después de leer el archivo");
    assert!(matches!(error, AgentError::Invalid(_)), "error = {error:?}");
    assert_eq!(agente.conversation_id(), None);
    assert!(agente.history().is_empty());
}

/// #76/#95: cerrar la app a mitad del turno no puede perder el mensaje de la
/// persona: se guarda al arrancar, no solo al final.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cerrar_a_mitad_del_turno_conserva_el_mensaje() {
    let base = tempfile::tempdir().unwrap();
    let runner = RunnerFalso::nuevo(Guion::EsperarCancelacion, (0, 0));
    let agente = armar(base.path(), Arc::clone(&runner));

    agente
        .empezar("mensaje que no se puede perder", turno())
        .expect("el turno arranca");
    runner.empezado.notified().await;

    let id = agente.conversation_id().expect("id de la conversación");
    let guardada = conversaciones(base.path())
        .load(&id)
        .expect("el mensaje del usuario se guarda al arrancar el turno");
    assert!(
        guardada.messages.iter().any(|mensaje| {
            mensaje.role == "user" && mensaje.content == "mensaje que no se puede perder"
        }),
        "el mensaje del usuario no llegó al disco a mitad del turno: {:?}",
        guardada.messages
    );

    agente.cancel();
    tokio::time::timeout(Duration::from_secs(10), async {
        while agente.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("el turno cancelado termina");
}

/// Un runner que pide una aprobación a la cola, como hace el arnés real.
struct RunnerAprobacion {
    approvals: Arc<ApprovalQueue>,
}

#[async_trait]
impl TurnRunner for RunnerAprobacion {
    async fn run(
        &self,
        _: Turno,
        _: &mut orus_harness::sessions::Session,
        cancel: CancelToken,
        _: Emisor,
    ) -> Result<(), ErrorTurno> {
        let llamada = ToolCall {
            name: "local_write_file".to_owned(),
            args: serde_json::json!({"path": "archivo.txt"}),
            ..ToolCall::default()
        };
        let approvals = Arc::clone(&self.approvals);
        let cancelacion = cancel.clone();
        let respuesta = tokio::task::spawn_blocking(move || {
            approvals.request(&llamada, Risk::Write, &cancelacion)
        })
        .await
        .expect("la espera de aprobación no entra en pánico");
        match respuesta {
            Ok(true) => Ok(()),
            Ok(false) => Err(ErrorTurno::Turno(RunnerError::Cancelado)),
            Err(ApprovalError::Vencida) => {
                cancel.cancelar();
                Err(ErrorTurno::Turno(RunnerError::Cancelado))
            }
            Err(_) => Err(ErrorTurno::Turno(RunnerError::Cancelado)),
        }
    }
}

/// #95: la tarjeta vence sin respuesta y el error nombra la aprobación, no al
/// agente. Vale tanto para el vencimiento de la tarjeta como para el plazo del
/// turno mientras la tarjeta sigue pendiente.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn un_vencimiento_con_aprobacion_pendiente_no_culpa_al_agente() {
    let casos = [
        (Duration::from_millis(50), Duration::from_secs(60)),
        (Duration::from_secs(30), Duration::from_secs(1)),
    ];
    for (espera, turno_limite) in casos {
        let base = tempfile::tempdir().unwrap();
        let cola = Arc::new(ApprovalQueue::with_wait(espera));
        let runner = Arc::new(RunnerAprobacion {
            approvals: Arc::clone(&cola),
        });
        let agente = Arc::new(
            Agent::new(conversaciones(base.path()), Arc::clone(&cola), runner)
                .with_turn_timeout(turno_limite),
        );

        let error = agente.send("hola", turno()).await.unwrap_err();
        let texto = error.to_string();
        assert!(
            texto.contains("aprobación venció"),
            "el error no nombra la aprobación vencida: {texto}"
        );
        assert!(!agente.busy(), "el turno suelta el agente");
        assert!(
            agente.error().contains("aprobación venció"),
            "la ventana tiene que ver el error: {:?}",
            agente.error()
        );
        let id = agente.conversation_id().expect("id de la conversación");
        let guardada = conversaciones(base.path())
            .load(&id)
            .expect("el mensaje del usuario queda guardado");
        assert!(
            guardada
                .messages
                .iter()
                .any(|mensaje| mensaje.role == "user" && mensaje.content == "hola")
        );
    }
}
