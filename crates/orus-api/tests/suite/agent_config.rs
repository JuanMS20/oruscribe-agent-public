//! `POST /api/agent/config`: valida, guarda y devuelve la vista.
//!
//! Los tests que guardan corren en un proceso hijo con `ORUSCRIBE_DATA_DIR`
//! temporal: `std::env::set_var` es `unsafe` en edition 2024 y este crate
//! prohíbe `unsafe`. Las claves son de mentira y nunca tocan el llavero real.

use std::sync::Arc;

use orus_app::{Agent, App, ApprovalQueue, Conversations, Secrets};
use orus_config::Settings;
use serde_json::{Value, json};

use super::soporte::{
    AppDePrueba, RunnerBloqueado, SecretosRegistrados, SinSesion, ajustes_openai, con_runtime,
    conversaciones_en, cuerpo_json, en_datos_aislados, error_de, guardar_settings, levantar,
    turno_de_prueba,
};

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

async fn configurar(base: &str, cuerpo: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/api/agent/config"))
        .json(&cuerpo)
        .send()
        .await
        .expect("pedir configuración")
}

#[test]
fn config_valido_guarda_y_devuelve_la_vista() {
    en_datos_aislados(
        "agent_config::config_valido_guarda_y_devuelve_la_vista",
        || {
            con_runtime(async {
                let carpeta = tempfile::tempdir().expect("carpeta permitida");
                let conversaciones = tempfile::tempdir().expect("conversaciones");
                let secretos = Arc::new(SecretosRegistrados::nuevo(None));
                let app = app_de_prueba(
                    Settings::default(),
                    secretos.clone(),
                    conversaciones_en(conversaciones.path()),
                );
                let (base, server) = levantar(app).await;

                let response = configurar(
                    &base,
                    json!({
                        "kind": " openai ",
                        "base_url": " https://api.openai.com/v1 ",
                        "model": " gpt-nuevo ",
                        "mode": "ask",
                        "api_key": "sk-nueva-12345678",
                        "folders": [carpeta.path().to_string_lossy(), "   "],
                        "programs": ["git"],
                        "wake_enabled": true,
                        "wake_per_minute": 5,
                        "wake_per_day": 7,
                        "wake_tokens_per_day": 900,
                        "voice_stt_url": " http://127.0.0.1:9000/v1/ ",
                        "voice_tts_voice": "  voz  "
                    }),
                )
                .await;
                assert_eq!(response.status(), 200);
                let vista = cuerpo_json(response).await;
                assert_eq!(vista["kind"], "openai");
                assert_eq!(vista["base_url"], "https://api.openai.com/v1");
                assert_eq!(vista["model"], "gpt-nuevo");
                assert_eq!(vista["mode"], "ask");
                assert_eq!(
                    vista["folders"][0],
                    carpeta.path().to_string_lossy().as_ref()
                );
                assert_eq!(
                    vista["folders"].as_array().map(Vec::len),
                    Some(1),
                    "la carpeta en blanco se omite"
                );
                assert_eq!(vista["programs"][0], "git");
                assert_eq!(vista["wake_per_minute"], 5);
                assert_eq!(vista["key_hint"], "5678");
                assert_eq!(vista["voice_stt_url"], "http://127.0.0.1:9000/v1");
                assert_eq!(vista["voice_tts_voice"], "voz");
                assert_eq!(
                    secretos.valor().as_deref(),
                    Some("api.openai.com:443\nsk-nueva-12345678"),
                    "la clave nueva queda en el llavero ligada a su host"
                );

                let disco: Value = serde_json::from_slice(
                    &std::fs::read(orus_config::data_dir().join("settings.json"))
                        .expect("leer settings.json"),
                )
                .expect("settings.json válido");
                assert_eq!(disco["agent"]["model"], "gpt-nuevo");
                assert_eq!(
                    disco["agent"]["folders"][0],
                    carpeta.path().to_string_lossy().as_ref()
                );

                // Una lista de carpetas vacía se acepta y se guarda vacía.
                let response = configurar(
                    &base,
                    json!({
                        "kind": "openai",
                        "base_url": "https://api.openai.com/v1",
                        "model": "gpt-prueba",
                        "mode": "ask",
                        "folders": []
                    }),
                )
                .await;
                assert_eq!(response.status(), 200);
                assert_eq!(
                    cuerpo_json(response).await["folders"]
                        .as_array()
                        .map(Vec::len),
                    Some(0)
                );

                server.abort();
                let _ = server.await;
            });
        },
    );
}

#[tokio::test]
async fn config_rechaza_las_entradas_invalidas() {
    let dir = tempfile::tempdir().expect("conversaciones");
    let app = app_de_prueba(
        Settings::default(),
        Arc::new(SecretosRegistrados::nuevo(None)),
        conversaciones_en(dir.path()),
    );
    let (base, server) = levantar(app).await;

    let mut casos: Vec<(Value, &str)> = vec![
        (json!({}), "la dirección del proveedor no es válida"),
        (
            json!({"base_url": "https://api.openai.com/v1", "model": null}),
            "escribe el modelo que quieres usar",
        ),
        (
            json!({
                "kind": "openai",
                "base_url": "https://api.openai.com/v1",
                "model": "   ",
                "mode": "ask"
            }),
            "escribe el modelo que quieres usar",
        ),
        (
            json!({
                "kind": "openai",
                "base_url": "https://api.openai.com/v1",
                "model": "gpt-prueba",
                "mode": " ask "
            }),
            "el modo debe ser autonomous, ask o readonly",
        ),
        (json!({"kind": "otro"}), "el cerebro debe ser org u openai"),
        (
            json!({
                "kind": "openai",
                "base_url": "https://api.openai.com/v1",
                "model": "gpt-prueba",
                "mode": "ask",
                "folders": ["carpeta-relativa"]
            }),
            "cada carpeta permitida tiene que ser una ruta absoluta",
        ),
        (
            json!({
                "kind": "openai",
                "base_url": "https://api.openai.com/v1",
                "model": "gpt-prueba",
                "mode": "ask",
                "programs": ["herramientas/git.exe"]
            }),
            "el programa \"herramientas/git.exe\" tiene que ser una ruta absoluta",
        ),
        (
            json!({
                "kind": "openai",
                "base_url": "https://api.openai.com/v1",
                "model": "gpt-prueba",
                "mode": "ask",
                "voice_stt_url": "http://ejemplo.com/v1"
            }),
            "la dirección de voz no es válida: la dirección del proveedor debe usar https; http solo se permite en localhost",
        ),
        (
            json!({
                "kind": "openai",
                "base_url": "https://api.openai.com/v1",
                "model": "gpt-prueba",
                "mode": "ask",
                "voice_tts_voice": "x".repeat(121)
            }),
            "la voz no puede tener más de 120 caracteres",
        ),
    ];
    for (extra, esperado) in [
        (
            json!({"wake_per_minute": 31}),
            "las ejecuciones por minuto tienen que estar entre 0 y 30 (0 = valor por defecto)",
        ),
        (
            json!({"wake_per_day": 501}),
            "las ejecuciones por día tienen que estar entre 0 y 500 (0 = valor por defecto)",
        ),
        (
            json!({"wake_tokens_per_day": 200_001}),
            "el presupuesto de tokens por día tiene que estar entre 0 y 200000 (0 = valor por defecto)",
        ),
    ] {
        let mut cuerpo = json!({
            "kind": "openai",
            "base_url": "https://api.openai.com/v1",
            "model": "gpt-prueba",
            "mode": "ask"
        });
        if let (Some(destino), Some(fuente)) = (cuerpo.as_object_mut(), extra.as_object()) {
            for (clave, valor) in fuente {
                destino.insert(clave.clone(), valor.clone());
            }
        }
        casos.push((cuerpo, esperado));
    }

    for (cuerpo, esperado) in casos {
        let response = configurar(&base, cuerpo).await;
        let (status, error) = error_de(response).await;
        assert_eq!(status, 400, "{esperado}");
        assert_eq!(error, esperado);
    }

    server.abort();
    let _ = server.await;
}

#[test]
fn config_de_org_conserva_los_ajustes_del_arnes() {
    en_datos_aislados(
        "agent_config::config_de_org_conserva_los_ajustes_del_arnes",
        || {
            con_runtime(async {
                let carpeta = tempfile::tempdir().expect("carpeta permitida");
                guardar_settings(json!({
                    "agent": {
                        "kind": "openai",
                        "base_url": "https://api.ejemplo/v1",
                        "model": "modelo-viejo",
                        "mode": "readonly",
                        "folders": [carpeta.path().to_string_lossy()],
                        "programs": ["git"],
                        "wake_enabled": true,
                        "wake_per_minute": 7,
                        "wake_per_day": 11,
                        "wake_tokens_per_day": 1234
                    }
                }));

                let conversaciones = tempfile::tempdir().expect("conversaciones");
                let secretos = Arc::new(SecretosRegistrados::nuevo(None));
                let app = app_de_prueba(
                    Settings::default(),
                    secretos.clone(),
                    conversaciones_en(conversaciones.path()),
                );
                let (base, server) = levantar(app).await;

                let response = configurar(
                    &base,
                    json!({
                        "kind": "org",
                        "voice_tts_voice": "  voz-nueva  ",
                        "wake_enabled": true,
                        "wake_per_minute": 7,
                        "wake_per_day": 11,
                        "wake_tokens_per_day": 1234
                    }),
                )
                .await;
                assert_eq!(response.status(), 200);
                let vista = cuerpo_json(response).await;
                assert_eq!(vista["kind"], "org");
                assert_eq!(vista["base_url"], "https://api.ejemplo/v1");
                assert_eq!(vista["model"], "modelo-viejo");
                assert_eq!(
                    vista["mode"], "ask",
                    "un modo antiguo sin elección explícita migra a Pedir permiso"
                );
                assert_eq!(
                    vista["folders"][0],
                    carpeta.path().to_string_lossy().as_ref()
                );
                assert_eq!(vista["programs"][0], "git");
                assert_eq!(vista["wake_enabled"], true);
                assert_eq!(vista["wake_per_minute"], 7);
                assert_eq!(vista["wake_per_day"], 11);
                assert_eq!(vista["wake_tokens_per_day"], 1234);
                assert_eq!(vista["voice_tts_voice"], "voz-nueva");
                assert!(secretos.puestos().is_empty(), "org no guarda clave");

                let response = configurar(
                    &base,
                    json!({
                        "kind": "org",
                        "wake_enabled": false,
                        "wake_per_minute": 0,
                        "wake_per_day": 0,
                        "wake_tokens_per_day": 0
                    }),
                )
                .await;
                assert_eq!(response.status(), 200);
                let vista = cuerpo_json(response).await;
                assert_eq!(vista["wake_enabled"], false);
                // 0 significa "valor por defecto": la vista devuelve 3/20/20000.
                assert_eq!(vista["wake_per_minute"], 3);
                assert_eq!(vista["wake_per_day"], 20);
                assert_eq!(vista["wake_tokens_per_day"], 20000);

                server.abort();
                let _ = server.await;
            });
        },
    );
}

#[test]
fn mismo_host_conserva_la_clave_y_cambio_de_host_da_400() {
    en_datos_aislados(
        "agent_config::mismo_host_conserva_la_clave_y_cambio_de_host_da_400",
        || {
            con_runtime(async {
                let conversaciones = tempfile::tempdir().expect("conversaciones");
                let secretos = Arc::new(SecretosRegistrados::nuevo(Some("sk-vieja-12345678")));
                let app = app_de_prueba(
                    ajustes_openai("https://api.openai.com/v1", "gpt-prueba"),
                    secretos.clone(),
                    conversaciones_en(conversaciones.path()),
                );
                let (base, server) = levantar(app).await;

                let response = configurar(
                    &base,
                    json!({
                        "kind": "openai",
                        "base_url": "https://api.openai.com/v2",
                        "model": "gpt-prueba",
                        "mode": "ask",
                        "api_key": ""
                    }),
                )
                .await;
                assert_eq!(response.status(), 200);
                assert_eq!(
                    cuerpo_json(response).await["base_url"],
                    "https://api.openai.com/v2"
                );
                assert_eq!(
                    secretos.valor().as_deref(),
                    Some("sk-vieja-12345678"),
                    "la clave anterior se conserva en el mismo host"
                );
                assert!(secretos.puestos().is_empty());

                let response = configurar(
                    &base,
                    json!({
                        "kind": "openai",
                        "base_url": "https://otro-proveedor.example/v1",
                        "model": "gpt-prueba",
                        "mode": "ask",
                        "api_key": ""
                    }),
                )
                .await;
                let (status, error) = error_de(response).await;
                assert_eq!(status, 400);
                assert_eq!(
                    error,
                    "cambiaste de proveedor: escribe también la clave de ese proveedor; la anterior no se manda a otro sitio"
                );
                assert!(secretos.puestos().is_empty(), "sin clave nueva no se toca");

                server.abort();
                let _ = server.await;
            });
        },
    );
}

#[test]
fn fallo_de_guardado_restaura_la_clave_anterior() {
    en_datos_aislados(
        "agent_config::fallo_de_guardado_restaura_la_clave_anterior",
        || {
            con_runtime(async {
                // Un settings.json que es carpeta hace fallar el rename final.
                let datos = orus_config::data_dir();
                std::fs::create_dir_all(&datos).expect("carpeta de datos");
                std::fs::create_dir(datos.join("settings.json"))
                    .expect("bloquear el settings.json con una carpeta");

                let conversaciones = tempfile::tempdir().expect("conversaciones");
                let secretos = Arc::new(SecretosRegistrados::nuevo(Some("sk-vieja-12345678")));
                let app = app_de_prueba(
                    ajustes_openai("https://api.viejo/v1", "modelo-viejo"),
                    secretos.clone(),
                    conversaciones_en(conversaciones.path()),
                );
                let (base, server) = levantar(app).await;

                let response = configurar(
                    &base,
                    json!({
                        "kind": "openai",
                        "base_url": "https://api.nuevo/v1",
                        "model": "modelo-nuevo",
                        "mode": "ask",
                        "api_key": "sk-nueva-12345678",
                        "folders": []
                    }),
                )
                .await;
                assert_eq!(response.status(), 500);
                assert_eq!(
                    secretos.valor().as_deref(),
                    Some("sk-vieja-12345678"),
                    "si falla el settings, la clave nueva no queda en el llavero"
                );

                let vista = cuerpo_json(
                    reqwest::get(format!("{base}/api/agent"))
                        .await
                        .expect("pedir la vista"),
                )
                .await;
                assert_eq!(vista["model"], "modelo-viejo");
                assert_eq!(vista["base_url"], "https://api.viejo/v1");

                server.abort();
                let _ = server.await;
            });
        },
    );
}

#[tokio::test]
async fn configuracion_ocupada_da_409() {
    let iniciado = Arc::new(tokio::sync::Notify::new());
    let liberar = Arc::new(tokio::sync::Notify::new());
    let runner = Arc::new(RunnerBloqueado {
        iniciado: Arc::clone(&iniciado),
        liberar: Arc::clone(&liberar),
    });
    let dir = tempfile::tempdir().expect("conversaciones");
    let conversaciones = conversaciones_en(dir.path());
    let agente = Arc::new(Agent::new(
        conversaciones.clone(),
        Arc::new(ApprovalQueue::new()),
        runner,
    ));
    let app = App::new(
        Box::new(SinSesion),
        Settings::default(),
        Arc::new(super::soporte::SinRed),
        Arc::new(super::soporte::SinRed),
    )
    .with_conversations(Arc::new(conversaciones))
    .with_agent(Arc::clone(&agente))
    .with_secrets(Arc::new(SecretosRegistrados::nuevo(None)));
    let (base, server) = levantar(app).await;

    let tarea = tokio::spawn(async move { agente.send("hola", turno_de_prueba()).await });
    iniciado.notified().await;

    let response = configurar(&base, json!({})).await;
    assert_eq!(response.status(), 409);
    assert_eq!(
        cuerpo_json(response).await["error"],
        "ya hay una ejecución del agente en curso"
    );

    liberar.notify_one();
    let _ = tarea.await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn cuerpo_de_mas_de_64_kib_da_413() {
    let dir = tempfile::tempdir().expect("conversaciones");
    let app = app_de_prueba(
        Settings::default(),
        Arc::new(SecretosRegistrados::nuevo(None)),
        conversaciones_en(dir.path()),
    );
    let (base, server) = levantar(app).await;

    let relleno = "a".repeat((64 << 10) + 1);
    let response = reqwest::Client::new()
        .post(format!("{base}/api/agent/config"))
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
}
