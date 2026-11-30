//! `POST /api/agent/test`: prueba el proveedor sin guardar nada.
//!
//! Los tests corren en un proceso hijo con `ORUSCRIBE_DATA_DIR` temporal, como
//! `agent_config.rs`: `std::env::set_var` es `unsafe` en edition 2024 y este
//! crate prohíbe `unsafe`. La costura del proveedor evita salir a la red.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use orus_app::{
    Agent, App, ApprovalQueue, ChatMessage, ChatReply, ChatRequest, Conversations, ProveedorFn,
    Provider, ProviderError, Secrets,
};
use orus_config::Settings;
use orus_org::doorbell::Config as DoorbellConfig;
use serde_json::{Value, json};

use super::soporte::{
    AppDePrueba, RunnerBloqueado, SecretosRegistrados, SinSesion, ajustes_openai, con_runtime,
    conversaciones_en, cuerpo_json, en_datos_aislados, levantar, turno_de_prueba,
};

/// Lo que el proveedor falso vio: la costura guarda base y clave, y el `chat`
/// guarda el modelo y el primer mensaje.
#[derive(Default)]
struct Registro {
    credenciales: Vec<(String, String)>,
    modelo: String,
    mensaje: String,
}

type RegistroCompartido = Arc<Mutex<Registro>>;

#[derive(Clone, Copy)]
enum Respuesta {
    Ok(&'static str),
    Falla(&'static str),
}

struct ProveedorFalso {
    registro: RegistroCompartido,
    respuesta: Respuesta,
}

#[async_trait]
impl Provider for ProveedorFalso {
    async fn chat(&self, peticion: ChatRequest) -> Result<ChatReply, ProviderError> {
        {
            let mut registro = self.registro.lock().expect("registro");
            registro.modelo = peticion.model;
            registro.mensaje = peticion
                .messages
                .first()
                .map(|mensaje| mensaje.content.clone())
                .unwrap_or_default();
        }
        match self.respuesta {
            Respuesta::Ok(texto) => Ok(ChatReply {
                message: ChatMessage {
                    role: "assistant".to_owned(),
                    content: texto.to_owned(),
                    ..ChatMessage::default()
                },
                prompt_tokens: 0,
                completion_tokens: 0,
            }),
            Respuesta::Falla(error) => Err(ProviderError::local(error.to_owned())),
        }
    }
}

fn costura(registro: &RegistroCompartido, respuesta: Respuesta) -> ProveedorFn {
    let registro = Arc::clone(registro);
    Arc::new(move |base, clave| {
        registro
            .lock()
            .expect("registro")
            .credenciales
            .push((base.to_owned(), clave.to_owned()));
        Ok(Arc::new(ProveedorFalso {
            registro: Arc::clone(&registro),
            respuesta,
        }) as Arc<dyn Provider>)
    })
}

fn app_de_prueba(
    settings: Settings,
    secretos: Arc<dyn Secrets>,
    conversaciones: Conversations,
) -> App {
    AppDePrueba::nuevo()
        .con_settings(settings)
        .con_secretos(secretos)
        .con_conversaciones(conversaciones)
        .construir()
}

async fn probar(base: &str, cuerpo: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/api/agent/test"))
        .json(&cuerpo)
        .send()
        .await
        .expect("probar el agente")
}

#[test]
fn sonda_ok_no_guarda_la_clave_ni_cambia_los_ajustes() {
    en_datos_aislados(
        "agent_test::sonda_ok_no_guarda_la_clave_ni_cambia_los_ajustes",
        || {
            con_runtime(async {
                let registro = Arc::new(Mutex::new(Registro::default()));
                let secretos = Arc::new(SecretosRegistrados::nuevo(Some("sk-guardada")));
                let dir = tempfile::tempdir().expect("conversaciones");
                let app = app_de_prueba(
                    ajustes_openai("https://api.viejo/v1", "modelo-viejo"),
                    secretos.clone(),
                    conversaciones_en(dir.path()),
                )
                .with_proveedor(costura(&registro, Respuesta::Ok("  ok  ")));
                let (base, server) = levantar(app).await;

                let antes = cuerpo_json(
                    reqwest::get(format!("{base}/api/agent"))
                        .await
                        .expect("vista antes"),
                )
                .await;

                let response = probar(
                    &base,
                    json!({
                        "kind": " openai ",
                        "base_url": " https://api.ejemplo/v1 ",
                        "model": " gpt-prueba ",
                        "api_key": " sk-prueba "
                    }),
                )
                .await;
                assert_eq!(response.status(), 200);
                let sonda = cuerpo_json(response).await;
                assert_eq!(sonda["ok"], true);
                assert_eq!(sonda["reply"], "ok", "la respuesta se recorta");
                assert!(sonda.get("error").is_none(), "sin error: {sonda}");
                assert!(
                    sonda.get("ms").and_then(Value::as_i64).is_some(),
                    "ms viaja siempre: {sonda}"
                );
                {
                    let registro = registro.lock().expect("registro");
                    assert_eq!(
                        registro.credenciales,
                        vec![("https://api.ejemplo/v1".to_owned(), "sk-prueba".to_owned())]
                    );
                    assert_eq!(registro.modelo, "gpt-prueba", "el modelo se recorta");
                    assert_eq!(registro.mensaje, "Responde solo: ok");
                }
                assert!(secretos.puestos().is_empty(), "probar no guarda la clave");

                let despues = cuerpo_json(
                    reqwest::get(format!("{base}/api/agent"))
                        .await
                        .expect("vista después"),
                )
                .await;
                assert_eq!(
                    antes, despues,
                    "probar no puede cambiar los ajustes guardados"
                );

                server.abort();
                let _ = server.await;
            });
        },
    );
}

#[test]
fn sonda_falla_y_rechaza_entradas_invalidas() {
    en_datos_aislados(
        "agent_test::sonda_falla_y_rechaza_entradas_invalidas",
        || {
            con_runtime(async {
                let dir = tempfile::tempdir().expect("conversaciones");
                let registro = Arc::new(Mutex::new(Registro::default()));
                let app = app_de_prueba(
                    Settings::default(),
                    Arc::new(SecretosRegistrados::nuevo(None)),
                    conversaciones_en(dir.path()),
                )
                .with_proveedor(costura(&registro, Respuesta::Falla("el proveedor falló")));
                let (base, server) = levantar(app).await;
                let response = probar(
                    &base,
                    json!({
                        "kind": "openai",
                        "base_url": "https://api.ejemplo/v1",
                        "model": "gpt",
                        "api_key": "sk-prueba"
                    }),
                )
                .await;
                assert_eq!(response.status(), 200, "el fallo del proveedor no es 500");
                let sonda = cuerpo_json(response).await;
                assert_eq!(sonda["ok"], false);
                assert_eq!(sonda["error"], "el proveedor falló");
                assert!(sonda.get("reply").is_none(), "sin reply: {sonda}");
                server.abort();
                let _ = server.await;

                let sin_base = {
                    let mut settings = Settings::default();
                    settings.agent.base_url.clear();
                    settings
                };
                for (settings, clave, cuerpo, esperado) in [
                    (
                        sin_base,
                        Some("sk-guardada"),
                        json!({"kind": "openai", "model": "gpt"}),
                        "escribe la dirección del proveedor",
                    ),
                    (
                        Settings::default(),
                        None,
                        json!({"kind": "openai", "base_url": "no-es-url", "model": "gpt", "api_key": "sk-prueba"}),
                        "la dirección del proveedor no es válida",
                    ),
                    (
                        ajustes_openai("https://api.viejo/v1", "modelo-viejo"),
                        None,
                        json!({"kind": "openai", "base_url": "https://api.viejo/v1", "model": "modelo-viejo"}),
                        "configura el agente antes de usarlo",
                    ),
                    (
                        Settings::default(),
                        None,
                        json!({"kind": "openai", "base_url": "https://api.ejemplo/v1", "model": "m".repeat(201), "api_key": "sk-prueba"}),
                        "el modelo no puede tener más de 200 caracteres",
                    ),
                    (
                        ajustes_openai("https://api.viejo/v1", "modelo-viejo"),
                        Some("sk-guardada"),
                        json!({"kind": "openai", "base_url": "https://api.nuevo/v1", "model": "modelo-viejo"}),
                        "cambiaste de proveedor: escribe también la clave de ese proveedor",
                    ),
                ] {
                    let dir = tempfile::tempdir().expect("conversaciones");
                    let app = app_de_prueba(
                        settings,
                        Arc::new(SecretosRegistrados::nuevo(clave)),
                        conversaciones_en(dir.path()),
                    );
                    let (base, server) = levantar(app).await;
                    let response = probar(&base, cuerpo).await;
                    assert_eq!(response.status(), 400, "{esperado}");
                    assert_eq!(cuerpo_json(response).await["error"], esperado);
                    server.abort();
                    let _ = server.await;
                }

                let dir = tempfile::tempdir().expect("conversaciones");
                let app = app_de_prueba(
                    Settings::default(),
                    Arc::new(SecretosRegistrados::nuevo(None)),
                    conversaciones_en(dir.path()),
                );
                let (base, server) = levantar(app).await;
                let relleno = "a".repeat((64 << 10) + 1);
                let response = reqwest::Client::new()
                    .post(format!("{base}/api/agent/test"))
                    .header("content-type", "application/json")
                    .body(format!(r#"{{"model":"{relleno}"}}"#))
                    .send()
                    .await
                    .expect("cuerpo grande");
                assert_eq!(response.status(), 413);
                let body = cuerpo_json(response).await;
                assert_eq!(body["code"], "cuerpo_grande");
                assert_eq!(
                    body["error"],
                    "el cuerpo de la petición pasa del máximo de la ruta"
                );
                server.abort();
                let _ = server.await;
            });
        },
    );
}

#[test]
fn sonda_bloqueada_por_un_turno_en_curso() {
    en_datos_aislados("agent_test::sonda_bloqueada_por_un_turno_en_curso", || {
        con_runtime(async {
            let iniciado = Arc::new(tokio::sync::Notify::new());
            let liberar = Arc::new(tokio::sync::Notify::new());
            let dir = tempfile::tempdir().expect("conversaciones");
            let conversaciones = conversaciones_en(dir.path());
            let agente = Arc::new(Agent::new(
                conversaciones.clone(),
                Arc::new(ApprovalQueue::new()),
                Arc::new(RunnerBloqueado {
                    iniciado: Arc::clone(&iniciado),
                    liberar: Arc::clone(&liberar),
                }),
            ));
            let app = App::new(
                Box::new(SinSesion),
                Settings::default(),
                Arc::new(super::soporte::SinRed),
                Arc::new(super::soporte::SinRed),
            )
            .with_conversations(Arc::new(conversaciones))
            .with_agent(Arc::clone(&agente))
            .with_secrets(Arc::new(SecretosRegistrados::nuevo(Some("sk"))));
            let (base, server) = levantar(app).await;

            let tarea = tokio::spawn(async move { agente.send("hola", turno_de_prueba()).await });
            iniciado.notified().await;

            let response = probar(&base, json!({"kind": "otro"})).await;
            let (status, error) = super::soporte::error_de(response).await;
            assert_eq!(status, 400, "el kind inválido gana a estar ocupado");
            assert_eq!(error, "el cerebro debe ser org u openai");

            let response = probar(&base, json!({"kind": "openai"})).await;
            assert_eq!(response.status(), 200, "ocupado no es 409 en esta ruta");
            let sonda = cuerpo_json(response).await;
            assert_eq!(sonda["ok"], false);
            assert_eq!(sonda["ms"], 0);
            assert_eq!(
                sonda["error"],
                "espera a que termine la ejecución en curso y vuelve a probar"
            );
            assert!(sonda.get("reply").is_none(), "sin reply: {sonda}");

            liberar.notify_one();
            let _ = tarea.await;
            server.abort();
            let _ = server.await;
        });
    });
}

#[test]
fn sonda_org_sin_conexion_o_sin_token() {
    en_datos_aislados("agent_test::sonda_org_sin_conexion_o_sin_token", || {
        con_runtime(async {
            let dir = tempfile::tempdir().expect("conversaciones");
            let app = app_de_prueba(
                Settings::default(),
                Arc::new(SecretosRegistrados::nuevo(None)),
                conversaciones_en(dir.path()),
            );
            let (base, server) = levantar(app).await;
            let response = probar(&base, json!({"kind": "org"})).await;
            assert_eq!(response.status(), 200);
            let sonda = cuerpo_json(response).await;
            assert_eq!(sonda["ok"], false);
            assert_eq!(
                sonda["error"],
                "aún no hay conexión con Oruscribe: espera a estar en línea"
            );
            server.abort();
            let _ = server.await;

            let dir = tempfile::tempdir().expect("conversaciones");
            let app = app_de_prueba(
                Settings::default(),
                Arc::new(SecretosRegistrados::nuevo(None)),
                conversaciones_en(dir.path()),
            );
            app.set_bell_config(DoorbellConfig {
                supabase_url: "https://proyecto.supabase.co/".to_owned(),
                ..DoorbellConfig::default()
            });
            let (base, server) = levantar(app).await;
            let response = probar(&base, json!({"kind": "org"})).await;
            assert_eq!(response.status(), 200);
            assert_eq!(
                cuerpo_json(response).await["error"],
                "el cerebro de la organización necesita una sesión activa: inicia sesión y vuelve a intentar"
            );
            server.abort();
            let _ = server.await;
        });
    });
}

#[test]
fn sonda_usa_los_ajustes_guardados_si_el_kind_viene_vacio() {
    en_datos_aislados(
        "agent_test::sonda_usa_los_ajustes_guardados_si_el_kind_viene_vacio",
        || {
            con_runtime(async {
                let registro = Arc::new(Mutex::new(Registro::default()));
                let mut settings = Settings::default();
                settings.agent.kind = "org".to_owned();
                settings.agent.base_url = "https://api.guardado/v1".to_owned();
                settings.agent.model = "modelo-guardado".to_owned();
                let dir = tempfile::tempdir().expect("conversaciones");
                let app = app_de_prueba(
                    settings,
                    Arc::new(SecretosRegistrados::nuevo(Some("sk-guardada"))),
                    conversaciones_en(dir.path()),
                )
                .with_proveedor(costura(&registro, Respuesta::Ok("ok")));
                let (base, server) = levantar(app).await;

                let response = probar(&base, json!({"kind": ""})).await;
                assert_eq!(response.status(), 200);
                let sonda = cuerpo_json(response).await;
                assert_eq!(sonda["ok"], true);
                {
                    let registro = registro.lock().expect("registro");
                    assert_eq!(
                        registro.credenciales,
                        vec![(
                            "https://api.guardado/v1".to_owned(),
                            "sk-guardada".to_owned()
                        )],
                        "kind vacío usa openai con la base y la clave guardadas"
                    );
                    assert_eq!(registro.modelo, "modelo-guardado");
                }
                server.abort();
                let _ = server.await;
            });
        },
    );
}
