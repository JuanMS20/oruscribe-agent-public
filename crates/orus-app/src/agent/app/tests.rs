#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use async_trait::async_trait;
use orus_auth::{Error as AuthError, Store, Token};
use orus_config::{AgentSettings, Settings};

use crate::agent::Secrets;
use crate::sesion::{App, Backend, Connector, Refresh, SessionError};

struct StoreVacio;

impl Store for StoreVacio {
    fn save(&self, _: Token) -> Result<(), AuthError> {
        Ok(())
    }

    fn load(&self) -> Result<Token, AuthError> {
        Err(AuthError::NoSession)
    }

    fn clear(&self) -> Result<(), AuthError> {
        Ok(())
    }
}

struct SinRed;

#[async_trait]
impl Connector for SinRed {
    async fn open(&self, _: &str, _: &str, _: &str) -> Result<Arc<dyn Backend>, SessionError> {
        Err(SessionError::Connect("sin red".to_owned()))
    }
}

#[async_trait]
impl Refresh for SinRed {
    async fn refresh(&self, _: &Token) -> Result<Token, SessionError> {
        Err(SessionError::RefreshRejected)
    }
}

struct Clave(Option<&'static str>);

impl Secrets for Clave {
    fn get(&self) -> Result<Option<String>, String> {
        Ok(self.0.map(str::to_owned))
    }

    fn set(&self, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn delete(&self) -> Result<(), String> {
        Ok(())
    }
}

struct ClaveRota;

impl Secrets for ClaveRota {
    fn get(&self) -> Result<Option<String>, String> {
        Err("llavero roto".to_owned())
    }

    fn set(&self, _: &str) -> Result<(), String> {
        Err("llavero roto".to_owned())
    }

    fn delete(&self) -> Result<(), String> {
        Err("llavero roto".to_owned())
    }
}

fn app_con(base_url: &str, secretos: Arc<dyn Secrets>) -> App {
    App::new(
        Box::new(StoreVacio),
        Settings {
            agent: AgentSettings {
                base_url: base_url.to_owned(),
                ..AgentSettings::default()
            },
            ..Settings::default()
        },
        Arc::new(SinRed),
        Arc::new(SinRed),
    )
    .with_secrets(secretos)
}

#[test]
fn clave_de_voz_solo_viaja_al_mismo_host() {
    let app = app_con("http://127.0.0.1:8080/v1", Arc::new(Clave(Some("clave"))));
    assert_eq!(
        app.clave_de_voz("http://127.0.0.1:8080/audio/speech"),
        Some("clave".to_owned())
    );
    assert_eq!(
        app.clave_de_voz("http://127.0.0.1:9090/audio/speech"),
        None,
        "otro puerto es otro host y no recibe la clave"
    );
    assert_eq!(
        app.clave_de_voz("https://otro.test/audio/transcriptions"),
        None
    );
}

#[test]
fn clave_de_voz_no_manda_clave_con_hosts_vacios() {
    let app = app_con("", Arc::new(Clave(Some("clave"))));
    assert_eq!(app.clave_de_voz(""), None, "dos vacíos no son coincidencia");
    assert_eq!(app.clave_de_voz("http://127.0.0.1:8080/audio/speech"), None);

    let app = app_con("http://127.0.0.1:8080/v1", Arc::new(Clave(Some("clave"))));
    assert_eq!(
        app.clave_de_voz(""),
        None,
        "sin destino no hay host que comparar"
    );
}

#[test]
fn clave_de_voz_sin_llavero_o_sin_clave_es_none() {
    let app = app_con("http://127.0.0.1:8080/v1", Arc::new(Clave(None)));
    assert_eq!(app.clave_de_voz("http://127.0.0.1:8080/audio/speech"), None);

    let app = app_con("http://127.0.0.1:8080/v1", Arc::new(Clave(Some(""))));
    assert_eq!(app.clave_de_voz("http://127.0.0.1:8080/audio/speech"), None);

    let app = app_con("http://127.0.0.1:8080/v1", Arc::new(ClaveRota));
    assert_eq!(
        app.clave_de_voz("http://127.0.0.1:8080/audio/speech"),
        None,
        "un llavero roto no manda una credencial a medias"
    );
}

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use orus_agent::CancelToken;
use orus_harness::ErrorTurno;
use orus_harness::sessions::{Session, Store as SessionStore};
use orus_org::doorbell::Config as DoorbellConfig;

use crate::agent::{Agent, AgentError, AgentInput, Emisor, TurnRunner, Turno};
use crate::approvals::ApprovalQueue;
use crate::conversations::Conversations;

struct RunnerNunca;

#[async_trait]
impl TurnRunner for RunnerNunca {
    async fn run(
        &self,
        _: Turno,
        _: &mut Session,
        _: CancelToken,
        _: Emisor,
    ) -> Result<(), ErrorTurno> {
        Ok(())
    }
}

fn conversaciones_aisladas() -> Conversations {
    let dir = tempfile::Builder::new()
        .prefix("oruscribe-agent-test-")
        .tempdir()
        .expect("carpeta temporal")
        .keep();
    Conversations::with_unscoped_store(SessionStore {
        dir: dir.join("conversations"),
        prefix: "c-".to_owned(),
    })
}

fn app_con_agente(base_url: &str, secretos: Arc<dyn Secrets>) -> App {
    app_con(base_url, secretos).with_agent(Arc::new(Agent::new(
        conversaciones_aisladas(),
        Arc::new(ApprovalQueue::new()),
        Arc::new(RunnerNunca),
    )))
}

fn app_con_clave(base_url: &str, cwd: &str) -> App {
    App::new(
        Box::new(StoreVacio),
        Settings {
            agent: AgentSettings {
                kind: "openai".to_owned(),
                base_url: base_url.to_owned(),
                model: "gpt-prueba".to_owned(),
                folders: vec![cwd.to_owned()],
                ..AgentSettings::default()
            },
            ..Settings::default()
        },
        Arc::new(SinRed),
        Arc::new(SinRed),
    )
    .with_secrets(Arc::new(Clave(Some("clave"))))
    .with_agent(Arc::new(Agent::new(
        conversaciones_aisladas(),
        Arc::new(ApprovalQueue::new()),
        Arc::new(RunnerNunca),
    )))
}

#[tokio::test]
async fn mi_clave_usa_pi_y_cuarenta_pasos() {
    let cwd = std::env::temp_dir();
    let app = app_con_clave("http://127.0.0.1:1/v1", &cwd.to_string_lossy());
    let turno = app
        .turno_para("hola")
        .await
        .expect("Mi clave no puede exigir la sesión de Oruscribe");
    assert_eq!(turno.toolset, crate::agent::Toolset::Pi);
    assert_eq!(turno.max_steps, 40);
    assert!(!turno.cerebro);
    assert!(turno.org_tools.is_empty());
}

#[tokio::test]
async fn mi_clave_sin_carpetas_no_hereda_el_hogar_y_arranca_en_ask() {
    let app = App::new(
        Box::new(StoreVacio),
        Settings {
            agent: AgentSettings {
                kind: "openai".to_owned(),
                base_url: "http://127.0.0.1:1/v1".to_owned(),
                model: "gpt-prueba".to_owned(),
                ..AgentSettings::default()
            },
            ..Settings::default()
        },
        Arc::new(SinRed),
        Arc::new(SinRed),
    )
    .with_secrets(Arc::new(Clave(Some("clave"))));

    let turno = app.turno_para_base("hola").await.expect("turno local");
    assert!(
        turno.folders.is_empty(),
        "no se concede el hogar implícitamente"
    );
    assert_eq!(turno.modo, "ask");
    if let Some(home) = std::env::home_dir() {
        assert_ne!(std::path::Path::new(&turno.cwd), home);
    }
}

/// Un llavero que cuenta sus lecturas y recuerda lo que le guardan.
struct ClaveContada {
    lecturas: Arc<AtomicUsize>,
    valor: std::sync::Mutex<String>,
}

impl Secrets for ClaveContada {
    fn get(&self) -> Result<Option<String>, String> {
        self.lecturas.fetch_add(1, Ordering::SeqCst);
        Ok(Some(self.valor.lock().expect("candado").clone()))
    }

    fn set(&self, clave: &str) -> Result<(), String> {
        *self.valor.lock().expect("candado") = clave.to_owned();
        Ok(())
    }

    fn delete(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Corre `cuerpo` en un proceso hijo con su propio `ORUSCRIBE_DATA_DIR`:
/// los tests de un mismo binario comparten entorno. `nombre` es la ruta
/// completa del test en este binario (p. ej. `agent::app::tests::x`).
fn en_datos_aislados(nombre: &str, cuerpo: fn()) {
    const MARCA_HIJO: &str = "ORUSCRIBE_AGENT_APP_TEST_HIJO";
    if std::env::var_os(MARCA_HIJO).is_some() {
        cuerpo();
        return;
    }
    let base = tempfile::tempdir().expect("carpeta temporal");
    let exe = std::env::current_exe().expect("ruta del binario de tests");
    let salida = Command::new(exe)
        .args(["--exact", nombre, "--test-threads=1", "--nocapture"])
        .env(MARCA_HIJO, "1")
        .env("ORUSCRIBE_DATA_DIR", base.path().join("datos"))
        .output()
        .expect("correr el test aislado en su proceso");
    assert!(
        salida.status.success(),
        "el test aislado {nombre} falló en su proceso: {}",
        String::from_utf8_lossy(&salida.stderr)
    );
    let stdout = String::from_utf8_lossy(&salida.stdout);
    assert!(
        stdout.contains("1 passed"),
        "el hijo no ejecutó {nombre}: {stdout}"
    );
}

/// #95: el sondeo de la vista no puede leer el llavero del sistema en
/// cada llamada: la pista de clave se cachea fuera del camino caliente.
#[test]
fn agent_view_no_lee_el_llavero_en_cada_sondeo() {
    let lecturas = Arc::new(AtomicUsize::new(0));
    let secretos = Arc::new(ClaveContada {
        lecturas: Arc::clone(&lecturas),
        valor: std::sync::Mutex::new("clave-larga-1234".to_owned()),
    });
    let app = app_con_agente("http://127.0.0.1:8080/v1", secretos);
    for _ in 0..5 {
        app.agent_view().expect("la vista sale");
    }
    assert_eq!(
        lecturas.load(Ordering::SeqCst),
        1,
        "el llavero se leyó en cada sondeo"
    );
}

/// Cambiar la clave invalida el cache: la vista siguiente muestra la
/// clave nueva, no la cacheada (#95).
#[test]
fn cambiar_la_clave_invalida_el_cache_de_la_vista() {
    en_datos_aislados(
        "agent::app::tests::cambiar_la_clave_invalida_el_cache_de_la_vista",
        || {
            let lecturas = Arc::new(AtomicUsize::new(0));
            let secretos = Arc::new(ClaveContada {
                lecturas: Arc::clone(&lecturas),
                valor: std::sync::Mutex::new("clave-larga-1234".to_owned()),
            });
            let app = app_con_agente(
                "http://127.0.0.1:8080/v1",
                secretos.clone() as Arc<dyn Secrets>,
            );
            let vista = app.agent_view().expect("la vista sale");
            assert_eq!(vista.key_hint, "1234");
            let antes = lecturas.load(Ordering::SeqCst);

            let input = AgentInput {
                kind: "openai".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                model: "modelo".to_owned(),
                mode: "ask".to_owned(),
                api_key: "clave-nueva-5678".to_owned(),
                ..AgentInput::default()
            };
            app.agent_configure(input).expect("configurar");

            let vista = app.agent_view().expect("la vista tras configurar");
            assert!(
                lecturas.load(Ordering::SeqCst) > antes,
                "la vista no volvió a leer el llavero tras cambiar la clave"
            );
            assert_eq!(vista.key_hint, "5678", "la vista muestra la clave vieja");

            let guardada = secretos.valor.lock().expect("candado").clone();
            assert!(
                guardada.starts_with("127.0.0.1:8080\n"),
                "la clave no quedó ligada al host: {guardada:?}"
            );
            *secretos.valor.lock().expect("candado") =
                "127.0.0.1:9090\nclave-nueva-5678".to_owned();
            assert_eq!(
                app.clave_de_voz("http://127.0.0.1:8080/audio/speech"),
                None,
                "una clave escrita para otro host no puede llegar al host guardado"
            );
        },
    );
}

/// #111: el interruptor y los topes del timbre se guardan también cuando
/// el cerebro es org, no solo con openai.
#[test]
fn configurar_org_guarda_el_despertar() {
    en_datos_aislados(
        "agent::app::tests::configurar_org_guarda_el_despertar",
        || {
            let app = app_con_agente("http://127.0.0.1:8080/v1", Arc::new(Clave(None)));
            let entrada = AgentInput {
                kind: "org".to_owned(),
                wake_enabled: true,
                wake_per_minute: 7,
                wake_per_day: 42,
                wake_tokens_per_day: 1234,
                ..AgentInput::default()
            };
            app.agent_configure(entrada).expect("configurar org");

            let cfg = orus_config::load();
            assert!(cfg.agent.wake_enabled, "org no guardó wake_enabled");
            assert_eq!(
                cfg.agent.wake_per_minute, 7,
                "org no guardó el tope por minuto"
            );
            assert_eq!(cfg.agent.wake_per_day, 42, "org no guardó el tope por día");
            assert_eq!(
                cfg.agent.wake_tokens_per_day, 1234,
                "org no guardó el tope de tokens"
            );
        },
    );
}

/// #127: los topes del timbre son un contrato del formulario, no del
/// proveedor. Con cerebro org un valor de 1.000.000/min se guardaba sin
/// rechazo y el servidor lo aplicaba como límite efectivo.
#[test]
fn configurar_org_rechaza_topes_fuera_de_rango() {
    en_datos_aislados(
        "agent::app::tests::configurar_org_rechaza_topes_fuera_de_rango",
        || {
            let app = app_con_agente("http://127.0.0.1:8080/v1", Arc::new(Clave(None)));
            let casos = [
                AgentInput {
                    kind: "org".to_owned(),
                    wake_per_minute: 1_000_000,
                    ..AgentInput::default()
                },
                AgentInput {
                    kind: "org".to_owned(),
                    wake_per_day: 501,
                    ..AgentInput::default()
                },
                AgentInput {
                    kind: "org".to_owned(),
                    wake_tokens_per_day: 200_001,
                    ..AgentInput::default()
                },
            ];
            for entrada in casos {
                let error = app
                    .agent_configure(entrada.clone())
                    .expect_err("el tope fuera de rango debe rechazarse con org");
                assert!(
                    matches!(error, AgentError::Invalid(_)),
                    "el rechazo debe ser de validación: {error}"
                );
            }
            let cfg = orus_config::load();
            assert_eq!(
                cfg.agent.wake_per_minute, 0,
                "el tope inválido no debe persistirse"
            );
            assert_eq!(
                cfg.agent.wake_per_day, 0,
                "el tope inválido no debe persistirse"
            );
            assert_eq!(
                cfg.agent.wake_tokens_per_day, 0,
                "el tope inválido no debe persistirse"
            );
        },
    );
}

/// #95: un deshacer parcial tiene que informar cuántas escrituras se
/// deshicieron antes del fallo, no responder como si no pasara nada.
#[test]
fn deshacer_parcial_informa_lo_ya_deshecho() {
    en_datos_aislados(
        "agent::app::tests::deshacer_parcial_informa_lo_ya_deshecho",
        || {
            let datos = orus_config::data_dir();
            let permitida = datos.join("permitida");
            std::fs::create_dir_all(&permitida).expect("carpeta permitida");
            let dentro = permitida.join("dentro.txt");
            std::fs::write(&dentro, b"nuevo").expect("archivo dentro");
            let fuera = datos.join("fuera.txt");
            std::fs::write(&fuera, b"nuevo").expect("archivo fuera");
            let diario = datos.join("journal");
            std::fs::create_dir_all(&diario).expect("carpeta del diario");
            let entrada = |id: &str, ruta: &std::path::Path| {
                serde_json::json!({
                    "id": id,
                    "path": ruta.to_string_lossy(),
                    "existed": false,
                    "backup": "",
                    "sha_after": "",
                    "size": 5,
                    "when": "2026-01-01T00:00:00Z"
                })
            };
            // La más vieja quedó fuera de la carpeta permitida; la más nueva
            // dentro. Deshacer las dos aplica la primera y falla en la segunda.
            let lineas = format!("{}\n{}\n", entrada("1", &fuera), entrada("2", &dentro));
            std::fs::write(diario.join("journal.jsonl"), lineas).expect("diario");

            let app = App::new(
                Box::new(StoreVacio),
                Settings {
                    agent: AgentSettings {
                        folders: vec![permitida.to_string_lossy().into_owned()],
                        ..AgentSettings::default()
                    },
                    ..Settings::default()
                },
                Arc::new(SinRed),
                Arc::new(SinRed),
            )
            .with_agent(Arc::new(Agent::new(
                conversaciones_aisladas(),
                Arc::new(ApprovalQueue::new()),
                Arc::new(RunnerNunca),
            )));

            let error = app
                .agent_undo(2, true)
                .expect_err("la escritura fuera de la carpeta no se puede deshacer");
            let texto = error.to_string();
            assert!(
                texto.contains("se deshicieron 1"),
                "el deshacer parcial se informó como si no pasara nada: {texto}"
            );
            assert!(!dentro.exists(), "la escritura ya deshecha queda deshecha");
            assert!(
                fuera.exists(),
                "la escritura fuera de la carpeta no se toca"
            );
        },
    );
}

#[test]
fn deshacer_sin_carpetas_no_hereda_el_hogar() {
    en_datos_aislados(
        "agent::app::tests::deshacer_sin_carpetas_no_hereda_el_hogar",
        || {
            let datos = orus_config::data_dir();
            std::fs::create_dir_all(&datos).expect("carpeta de datos");
            let archivo = datos.join("sin-permiso.txt");
            std::fs::write(&archivo, b"no tocar").expect("archivo");
            let diario = datos.join("journal");
            std::fs::create_dir_all(&diario).expect("carpeta del diario");
            let entrada = serde_json::json!({
                "id": "1",
                "path": archivo.to_string_lossy(),
                "existed": false,
                "backup": "",
                "sha_after": "",
                "size": 8,
                "when": "2026-01-01T00:00:00Z"
            });
            std::fs::write(diario.join("journal.jsonl"), format!("{entrada}\n")).expect("diario");

            let hogar = datos.to_string_lossy().into_owned();
            temp_env::with_vars(
                [
                    ("USERPROFILE", Some(hogar.as_str())),
                    ("HOME", Some(hogar.as_str())),
                ],
                || {
                    let app = app_con_agente("", Arc::new(Clave(None)));
                    let error = app
                        .agent_undo(1, true)
                        .expect_err("sin carpetas permitidas no se deshace");
                    assert!(
                        matches!(error, SessionError::Invalido(_)),
                        "error inesperado: {error}"
                    );
                    assert!(archivo.exists(), "el archivo fuera de permisos se tocó");
                },
            );
        },
    );
}

#[tokio::test]
async fn token_opaco_no_parece_listo_y_fallo_del_timbre_no_es_nota() {
    struct ConSyn;

    impl Store for ConSyn {
        fn save(&self, _: Token) -> Result<(), AuthError> {
            Ok(())
        }

        fn load(&self) -> Result<Token, AuthError> {
            serde_json::from_value(serde_json::json!({"access_token": "syn_opaco"}))
                .map_err(|_| AuthError::NoSession)
        }

        fn clear(&self) -> Result<(), AuthError> {
            Ok(())
        }
    }

    let mut settings = Settings::default();
    settings.agent.kind = "org".to_owned();
    let app = App::new(
        Box::new(ConSyn),
        settings,
        Arc::new(SinRed),
        Arc::new(SinRed),
    )
    .with_agent(Arc::new(Agent::new(
        conversaciones_aisladas(),
        Arc::new(ApprovalQueue::new()),
        Arc::new(RunnerNunca),
    )));
    app.set_bell_config(DoorbellConfig {
        supabase_url: "http://127.0.0.1:1".to_owned(),
        ..DoorbellConfig::default()
    });
    assert!(
        app.agent_view().expect("la vista sale").needs_login,
        "un token syn_ no puede parecer una sesión lista para el cerebro"
    );

    let local = app_con_clave(
        "http://127.0.0.1:1/v1",
        &std::env::temp_dir().to_string_lossy(),
    );
    let mut turno = local
        .turno_para("hola")
        .await
        .expect("Mi clave arma el turno");
    turno.cerebro = true;
    turno.proveedor = None;
    let error = local
        .preparar_org(turno)
        .await
        .err()
        .expect("sin timbre no hay proveedor, aunque haya nota");
    assert!(
        matches!(error, AgentError::Sesion(_)) || error.to_string().contains("conexión"),
        "el fallo del timbre se disfrazó de nota: {error}"
    );

    let agente = local.agent().expect("la app lleva el agente");
    let turno = local
        .turno_para("hola")
        .await
        .expect("Mi clave arma el turno");
    agente
        .empezar_con("hola", turno, |_| {
            Box::pin(async move { Err(AgentError::Invalid("timbre caído".to_owned())) })
        })
        .expect("el turno arranca");
    tokio::task::yield_now().await;
    assert_eq!(
        agente.error(),
        "timbre caído",
        "un fallo de preparación no llegó al estado del agente"
    );
    assert!(!agente.busy());
}

#[tokio::test]
async fn el_turno_del_despertador_recibe_el_presupuesto_restante() {
    let local = app_con_clave(
        "http://127.0.0.1:1/v1",
        &std::env::temp_dir().to_string_lossy(),
    );

    let limitado = local
        .turno_para_con_limite("hola", 321)
        .await
        .expect("arma el turno del despertador");
    assert_eq!(limitado.max_tokens, 321);

    let normal = local
        .turno_para("hola")
        .await
        .expect("arma el turno normal");
    assert_eq!(
        normal.max_tokens, 0,
        "el turno de la persona no hereda el cupo"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn un_panico_o_un_stop_durante_la_preparacion_no_dejan_el_agente_ocupado() {
    let local = app_con_clave(
        "http://127.0.0.1:1/v1",
        &std::env::temp_dir().to_string_lossy(),
    );
    let agente = local.agent().expect("la app lleva el agente");

    let turno = local.turno_para("hola").await.expect("arma el turno");
    agente
        .empezar_con("hola", turno, |_| {
            Box::pin(async move { panic!("preparación rota") })
        })
        .expect("el turno arranca");
    for _ in 0..100 {
        if !agente.busy() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !agente.busy(),
        "un pánico en la preparación dejó el agente ocupado"
    );

    let turno = local.turno_para("hola").await.expect("arma el turno");
    agente
        .empezar_con("hola", turno, |_| {
            Box::pin(async move { std::future::pending().await })
        })
        .expect("el turno arranca");
    assert!(agente.busy());
    agente.cancel();
    for _ in 0..100 {
        if !agente.busy() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!agente.busy(), "Stop no cortó la preparación");
}
