#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;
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

struct RunnerNunca;

#[async_trait]
impl crate::agent::TurnRunner for RunnerNunca {
    async fn run(
        &self,
        _: crate::agent::Turno,
        _: &mut orus_harness::sessions::Session,
        _: orus_agent::CancelToken,
        _: crate::agent::Emisor,
    ) -> Result<(), orus_harness::ErrorTurno> {
        Ok(())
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

fn conversaciones_aisladas() -> crate::conversations::Conversations {
    let dir = tempfile::Builder::new()
        .prefix("oruscribe-agent-test-")
        .tempdir()
        .expect("carpeta temporal")
        .keep();
    crate::conversations::Conversations::with_unscoped_store(orus_harness::sessions::Store {
        dir: dir.join("conversations"),
        prefix: "c-".to_owned(),
    })
}

fn app_con_agente(base_url: &str, secretos: Arc<dyn Secrets>) -> App {
    app_con(base_url, secretos).with_agent(Arc::new(crate::agent::Agent::new(
        conversaciones_aisladas(),
        Arc::new(crate::approvals::ApprovalQueue::new()),
        Arc::new(RunnerNunca),
    )))
}

/// La clave solo viaja a su host: nunca a otro puerto, a otro host, ni con
/// hosts vacíos; un llavero roto o sin clave no manda credencial a medias.
#[test]
fn la_clave_de_voz_solo_viaja_al_mismo_host() {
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
    assert_eq!(
        app.clave_de_voz(""),
        None,
        "sin destino no hay host que comparar"
    );

    let sin_base = app_con("", Arc::new(Clave(Some("clave"))));
    assert_eq!(
        sin_base.clave_de_voz(""),
        None,
        "dos vacíos no son coincidencia"
    );
    assert_eq!(
        sin_base.clave_de_voz("http://127.0.0.1:8080/audio/speech"),
        None
    );

    let casos: [Arc<dyn Secrets>; 3] = [
        Arc::new(Clave(None)),
        Arc::new(Clave(Some(""))),
        Arc::new(ClaveRota),
    ];
    for secretos in casos {
        let app = app_con("http://127.0.0.1:8080/v1", secretos);
        assert_eq!(
            app.clave_de_voz("http://127.0.0.1:8080/audio/speech"),
            None,
            "sin clave legible no se manda una credencial a medias"
        );
    }
}

/// Corre `cuerpo` en un proceso hijo con su propio `ORUSCRIBE_DATA_DIR`:
/// los tests de un mismo binario comparten entorno.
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
    assert!(
        String::from_utf8_lossy(&salida.stdout).contains("1 passed"),
        "el hijo no ejecutó {nombre}"
    );
}

fn app_con_carpeta(permitida: &std::path::Path) -> App {
    App::new(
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
    .with_agent(Arc::new(crate::agent::Agent::new(
        conversaciones_aisladas(),
        Arc::new(crate::approvals::ApprovalQueue::new()),
        Arc::new(RunnerNunca),
    )))
}

fn escribir_journal(entradas: &str) {
    let diario = orus_config::data_dir().join("journal");
    std::fs::create_dir_all(&diario).expect("carpeta del diario");
    std::fs::write(diario.join("journal.jsonl"), entradas).expect("diario");
}

fn entrada_journal(id: &str, ruta: &std::path::Path, size: usize) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "id": id,
            "path": ruta.to_string_lossy(),
            "existed": false,
            "backup": "",
            "sha_after": "",
            "size": size,
            "when": "2026-01-01T00:00:00Z"
        })
    )
}

/// #95: un deshacer parcial informa cuántas escrituras se deshicieron antes
/// del fallo y no toca lo que quedó fuera de la carpeta permitida.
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
            // La más vieja quedó fuera de la carpeta permitida; la más nueva
            // dentro: deshacer las dos aplica la primera y falla en la segunda.
            escribir_journal(
                &(entrada_journal("1", &fuera, 5) + &entrada_journal("2", &dentro, 5)),
            );

            let error = app_con_carpeta(&permitida)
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
            escribir_journal(&entrada_journal("1", &archivo, 8));

            let hogar = datos.to_string_lossy().into_owned();
            temp_env::with_vars(
                [
                    ("USERPROFILE", Some(hogar.as_str())),
                    ("HOME", Some(hogar.as_str())),
                ],
                || {
                    let error = app_con_agente("", Arc::new(Clave(None)))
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

/// #111/#127: los topes del despertar se guardan también con cerebro org y se
/// validan como contrato del formulario, no del proveedor.
#[test]
fn configurar_org_guarda_y_valida_los_topes_del_despertar() {
    en_datos_aislados(
        "agent::app::tests::configurar_org_guarda_y_valida_los_topes_del_despertar",
        || {
            let app = app_con_agente("http://127.0.0.1:8080/v1", Arc::new(Clave(None)));
            app.agent_configure(crate::agent::AgentInput {
                kind: "org".to_owned(),
                wake_enabled: true,
                wake_per_minute: 7,
                wake_per_day: 42,
                wake_tokens_per_day: 1234,
                ..crate::agent::AgentInput::default()
            })
            .expect("configurar org");

            let cfg = orus_config::load();
            assert!(cfg.agent.wake_enabled, "org no guardó wake_enabled");
            assert_eq!(cfg.agent.wake_per_minute, 7);
            assert_eq!(cfg.agent.wake_per_day, 42);
            assert_eq!(cfg.agent.wake_tokens_per_day, 1234);

            let fuera_de_rango = [
                crate::agent::AgentInput {
                    kind: "org".to_owned(),
                    wake_per_minute: 1_000_000,
                    ..crate::agent::AgentInput::default()
                },
                crate::agent::AgentInput {
                    kind: "org".to_owned(),
                    wake_per_day: 501,
                    ..crate::agent::AgentInput::default()
                },
                crate::agent::AgentInput {
                    kind: "org".to_owned(),
                    wake_tokens_per_day: 200_001,
                    ..crate::agent::AgentInput::default()
                },
            ];
            for entrada in fuera_de_rango {
                let error = app
                    .agent_configure(entrada)
                    .expect_err("el tope fuera de rango debe rechazarse con org");
                assert!(
                    matches!(error, crate::agent::AgentError::Invalid(_)),
                    "el rechazo debe ser de validación: {error}"
                );
            }
            let cfg = orus_config::load();
            assert_eq!(
                cfg.agent.wake_per_minute, 7,
                "el tope inválido no debe persistirse"
            );
            assert_eq!(
                cfg.agent.wake_per_day, 42,
                "el tope inválido no debe persistirse"
            );
            assert_eq!(
                cfg.agent.wake_tokens_per_day, 1234,
                "el tope inválido no debe persistirse"
            );
        },
    );
}
