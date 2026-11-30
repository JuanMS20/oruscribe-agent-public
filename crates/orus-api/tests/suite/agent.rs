//! Rutas del agente: envío (`/api/agent/send`), vista, diario, reglas,
//! aprobaciones, cancelación, conversaciones, deshacer y cupo del turno.
//!
//! El diario y `settings.json` viven en un `ORUSCRIBE_DATA_DIR` temporal dentro
//! de un proceso hijo: ningún test toca el perfil real. Un `TurnRunner` falso
//! frena el turno con un `Notify` para observar lo que recibió la ruta antes de
//! que termine, como la ventana real.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orus_app::{
    Agent, AgentImage, App, ApprovalQueue, CancelToken, Conversations, Emisor, ErrorTurno, Session,
    TurnRunner, Turno,
};
use orus_config::{AgentSettings, Settings};
use orus_org::doorbell::Config as DoorbellConfig;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::soporte::{
    AppDePrueba, ConSesion, ConectorCompartido, ConectorPrueba, RunnerBloqueado, RunnerOk,
    Secretos, SinDespertar, SinRed, SinSesion, afirmar_cabeceras, conversaciones_en, cuerpo_json,
    en_datos_aislados, levantar, turno_de_prueba,
};

/// Lo que la ruta armó, sin los tipos que no son `Debug`.
#[derive(Clone)]
struct TurnoVisto {
    base_url: String,
    modelo: String,
    modo: String,
    cwd: String,
    folders: Vec<String>,
    mensaje: String,
    imagenes: Vec<AgentImage>,
    clave: String,
    proveedor: bool,
    programas: Vec<String>,
    org_tools: Vec<String>,
    org_note: String,
    cost_input_per_mtok: f64,
    cost_output_per_mtok: f64,
}

#[derive(Default)]
struct Senal {
    empezado: Notify,
    liberar: Notify,
    terminado: Notify,
    visto: Mutex<Option<TurnoVisto>>,
}

struct RunnerSenal {
    senal: Arc<Senal>,
}

#[async_trait]
impl TurnRunner for RunnerSenal {
    async fn run(
        &self,
        turno: Turno,
        _: &mut Session,
        _: CancelToken,
        _: Emisor,
    ) -> Result<(), ErrorTurno> {
        let visto = TurnoVisto {
            base_url: turno.base_url,
            modelo: turno.modelo,
            modo: turno.modo,
            cwd: turno.cwd,
            folders: turno.folders,
            mensaje: turno.mensaje,
            imagenes: turno
                .imagenes
                .into_iter()
                .map(|imagen| AgentImage {
                    mime: imagen.mime,
                    data: imagen.data,
                    preview: imagen.preview,
                })
                .collect(),
            clave: turno.clave,
            proveedor: turno.proveedor.is_some(),
            programas: turno.programas,
            org_tools: turno
                .org_tools
                .iter()
                .map(|herramienta| herramienta.spec().name)
                .collect(),
            org_note: turno.org_note,
            cost_input_per_mtok: turno.cost_input_per_mtok,
            cost_output_per_mtok: turno.cost_output_per_mtok,
        };
        *self.senal.visto.lock().expect("guardar el turno") = Some(visto);
        self.senal.empezado.notify_one();
        self.senal.liberar.notified().await;
        self.senal.terminado.notify_one();
        Ok(())
    }
}

fn ajustes(carpeta: Option<&Path>) -> Settings {
    Settings {
        org_slug: "syncra".to_owned(),
        agent: AgentSettings {
            kind: "openai".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            model: "gpt-prueba".to_owned(),
            mode: "ask".to_owned(),
            programs: vec!["git".to_owned()],
            wake_enabled: true,
            voice_stt_url: "http://127.0.0.1:9000/v1".to_owned(),
            cost_input_per_mtok: 3.0,
            cost_output_per_mtok: 15.0,
            folders: carpeta
                .map(|carpeta| vec![carpeta.to_string_lossy().into_owned()])
                .unwrap_or_default(),
            ..AgentSettings::default()
        },
        ..Settings::default()
    }
}

fn app_de_prueba(
    settings: Settings,
    clave: Option<&str>,
    conversaciones: Conversations,
    runner: Arc<dyn TurnRunner>,
) -> App {
    let mut app = AppDePrueba::nuevo()
        .con_store(Box::new(ConSesion))
        .con_connector(Arc::new(ConectorPrueba))
        .con_settings(settings)
        .con_clave(clave)
        .con_conversaciones(conversaciones)
        .con_runner(runner)
        .construir();
    // `connect` reintenta con su backoff; en el test no hay nada que esperar.
    app.set_connect_backoff(Duration::ZERO);
    app
}

fn app_sin_sesion(
    settings: Settings,
    clave: Option<&str>,
    conversaciones: Conversations,
    runner: Arc<dyn TurnRunner>,
) -> App {
    AppDePrueba::nuevo()
        .con_settings(settings)
        .con_clave(clave)
        .con_conversaciones(conversaciones)
        .con_runner(runner)
        .construir()
}

async fn enviar(base: &str, cuerpo: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/api/agent/send"))
        .json(&cuerpo)
        .send()
        .await
        .expect("enviar el mensaje")
}

/// Arranca un turno válido y espera a que el runner avise que empezó: desde
/// ahí el agente queda ocupado hasta `senal.liberar`.
async fn ocupar(base: &str, senal: &Senal) {
    let primero = enviar(base, json!({"text": "primero"})).await;
    assert_eq!(primero.status(), 200);
    tokio::time::timeout(Duration::from_secs(5), senal.empezado.notified())
        .await
        .expect("el turno no arrancó");
}

async fn liberar(senal: &Senal) {
    senal.liberar.notify_one();
    tokio::time::timeout(Duration::from_secs(5), senal.terminado.notified())
        .await
        .expect("el turno no terminó");
}

async fn turno_visto(senal: &Senal) -> TurnoVisto {
    tokio::time::timeout(Duration::from_secs(5), senal.empezado.notified())
        .await
        .expect("el turno no arrancó");
    senal
        .visto
        .lock()
        .expect("leer el turno")
        .clone()
        .expect("el runner recibió el turno")
}

/// PNG de 1x1 transparente, el archivo real más pequeño que se puede mandar.
const PNG_MINIMO: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lU7c5wAAAABJRU5ErkJggg==";

#[tokio::test]
async fn envio_valido_responde_antes_y_el_runner_ve_el_turno() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let senal = Arc::new(Senal::default());
    let app = app_de_prueba(
        ajustes(Some(dir.path())),
        Some("sk-12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerSenal {
            senal: Arc::clone(&senal),
        }),
    );
    // La app real arranca conectada (`boot`); con la conexión hecha, la
    // preparación del turno no rebindea las conversaciones a mitad.
    let _ = app.client().await;
    let (base, server) = levantar(app).await;

    let previa = format!("data:image/png;base64,{PNG_MINIMO}");
    let response = enviar(
        &base,
        json!({
            "text": "  hola mundo  ",
            "images": [{"mime": "image/png", "data": PNG_MINIMO, "preview": previa.clone()}],
        }),
    )
    .await;
    assert_eq!(response.status(), 200, "el turno se acepta enseguida");
    afirmar_cabeceras(&response);
    assert_eq!(cuerpo_json(response).await, json!({"ok": true}));

    let visto = turno_visto(&senal).await;
    assert_eq!(visto.mensaje, "hola mundo", "el texto se recorta");
    assert_eq!(visto.base_url, "https://api.openai.com/v1");
    assert_eq!(visto.modelo, "gpt-prueba");
    assert_eq!(visto.modo, "ask");
    assert_eq!(visto.cwd, dir.path().to_string_lossy());
    assert_eq!(
        visto.folders,
        vec![dir.path().to_string_lossy().into_owned()],
        "todas las carpetas de los ajustes viajan al turno"
    );
    assert_eq!(visto.clave, "sk-12345678");
    assert!(
        !visto.proveedor,
        "sin cerebro org el turno no lleva proveedor"
    );
    assert_eq!(visto.programas, ["git"]);
    assert_eq!(
        visto.org_tools,
        ["get_my_tasks"],
        "las herramientas MCP de la organización viajan al turno"
    );
    assert_eq!(visto.org_note, "");
    assert_eq!(visto.cost_input_per_mtok, 3.0);
    assert_eq!(visto.cost_output_per_mtok, 15.0);
    assert_eq!(visto.imagenes.len(), 1, "la imagen llega al turno");
    assert_eq!(visto.imagenes[0].mime, "image/png");
    assert_eq!(
        visto.imagenes[0].data, PNG_MINIMO,
        "el data llega completo y re-codificado en base64"
    );
    assert_eq!(
        visto.imagenes[0].preview, previa,
        "la miniatura se conserva"
    );

    liberar(&senal).await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_rechaza_cuerpos_y_archivos_invalidos() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let app = app_de_prueba(
        ajustes(Some(dir.path())),
        Some("sk-12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;

    for (cuerpo, esperado) in [
        (
            json!({"text": "   "}),
            "escribe un mensaje o adjunta una imagen",
        ),
        (
            json!({"text": "a".repeat(80_001)}),
            "el mensaje no puede tener más de 80000 caracteres",
        ),
        (
            json!({
                "text": "mira esto",
                "images": [{"mime": "image/png", "data": "aG9sYQ=="}],
            }),
            "el archivo no es la imagen que dice ser",
        ),
    ] {
        let response = enviar(&base, cuerpo).await;
        assert_eq!(response.status(), 400);
        assert_eq!(cuerpo_json(response).await["error"], esperado);
    }

    let response = reqwest::Client::new()
        .post(format!("{base}/api/agent/send"))
        .body(vec![b'a'; (24 << 20) + 1])
        .send()
        .await
        .expect("enviar el cuerpo grande");
    assert_eq!(response.status(), 413);
    assert_eq!(cuerpo_json(response).await["code"], "cuerpo_grande");

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_org_rechaza_imagen_y_avisa_sin_conexion() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let mut settings = ajustes(None);
    settings.agent.kind = "org".to_owned();
    let app = app_de_prueba(
        settings,
        None,
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let response = enviar(
        &base,
        json!({
            "text": "mira",
            "images": [{"mime": "image/png", "data": PNG_MINIMO}],
        }),
    )
    .await;
    assert_eq!(response.status(), 400);
    assert_eq!(
        cuerpo_json(response).await["error"],
        "el cerebro de la organización todavía no recibe imágenes: cambia a tu propia clave o quita la imagen"
    );
    server.abort();
    let _ = server.await;

    // Con sesión guardada y sin conector org: hay a quién preguntar y la
    // respuesta es «todavía no hay conexión», no «no has iniciado sesión».
    let mut settings = ajustes(None);
    settings.agent.kind = "org".to_owned();
    let app = AppDePrueba::nuevo()
        .con_store(Box::new(ConSesion))
        .con_connector(Arc::new(SinRed))
        .con_settings(settings)
        .con_clave(None)
        .con_conversaciones(conversaciones_en(&dir.path().join("conversaciones")))
        .con_runner(Arc::new(RunnerOk))
        .construir();
    let mut app = app;
    app.set_connect_backoff(Duration::ZERO);
    let (base, server) = levantar(app).await;
    let response = enviar(&base, json!({"text": "hola"})).await;
    assert_eq!(response.status(), 400);
    assert_eq!(
        cuerpo_json(response).await["error"],
        "aún no hay conexión con Oruscribe: espera a estar en línea y vuelve a intentar"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_con_openai_sin_modelo_es_400_y_con_mi_clave_sin_sesion_arranca() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let mut settings = ajustes(Some(dir.path()));
    settings.agent.model.clear();
    let app = app_de_prueba(
        settings,
        Some("sk-12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let response = enviar(&base, json!({"text": "hola"})).await;
    assert_eq!(response.status(), 400);
    assert_eq!(
        cuerpo_json(response).await["error"],
        "configura el agente antes de usarlo"
    );
    server.abort();
    let _ = server.await;

    let app = app_sin_sesion(
        ajustes(Some(dir.path())),
        Some("sk-12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let response = enviar(&base, json!({"text": "hola"})).await;
    assert_eq!(
        response.status(),
        200,
        "Mi clave no puede exigir la sesión de Oruscribe"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_ocupado_gana_a_las_validaciones() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let senal = Arc::new(Senal::default());
    let app = app_sin_sesion(
        ajustes(Some(dir.path())),
        Some("sk-12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerSenal {
            senal: Arc::clone(&senal),
        }),
    );
    let (base, server) = levantar(app).await;
    ocupar(&base, &senal).await;

    for cuerpo in [
        json!({"text": "   "}),
        json!({"text": "mira", "images": [{"mime": "image/png", "data": "aG9sYQ=="}]}),
    ] {
        let response = enviar(&base, cuerpo).await;
        assert_eq!(response.status(), 409, "ocupado gana a la validación");
        assert_eq!(
            cuerpo_json(response).await["error"],
            "ya hay una ejecución del agente en curso"
        );
    }

    liberar(&senal).await;
    server.abort();
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dos_envios_simultaneos_uno_recibe_200_y_el_otro_409() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let senal = Arc::new(Senal::default());
    let conversaciones = conversaciones_en(&dir.path().join("conversaciones"));
    let agente = Arc::new(Agent::new(
        conversaciones.clone(),
        Arc::new(ApprovalQueue::new()),
        Arc::new(RunnerSenal {
            senal: Arc::clone(&senal),
        }),
    ));
    let app = App::new(
        Box::new(SinSesion),
        ajustes(Some(dir.path())),
        Arc::new(ConectorPrueba),
        Arc::new(SinRed),
    )
    .with_conversations(Arc::new(conversaciones))
    .with_agent(agente)
    .with_secrets(Arc::new(Secretos(Some("sk-12345678".to_owned()))))
    .with_wake_log(Arc::new(SinDespertar));
    let (base, server) = levantar(app).await;

    let (uno, dos) = tokio::join!(
        enviar(&base, json!({"text": "uno"})),
        enviar(&base, json!({"text": "dos"})),
    );
    let mut estados = [uno.status().as_u16(), dos.status().as_u16()];
    estados.sort_unstable();
    assert_eq!(
        estados,
        [200, 409],
        "solo un envío reserva el agente antes de responder"
    );
    let perdedor = if uno.status() == 409 { uno } else { dos };
    assert_eq!(
        cuerpo_json(perdedor).await["error"],
        "ya hay una ejecución del agente en curso"
    );

    liberar(&senal).await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_no_espera_a_la_organizacion_lenta_y_devuelve_409_si_se_repite() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let senal = Arc::new(Senal::default());
    let app = AppDePrueba::nuevo()
        .con_store(Box::new(ConSesion))
        .con_connector(Arc::new(ConectorCompartido(Arc::new(
            super::soporte::BackendDePrueba::nuevo().con_tool_specs_lentos(Duration::from_secs(3)),
        ))))
        .con_settings(ajustes(Some(dir.path())))
        .con_clave(Some("sk-12345678"))
        .con_conversaciones(conversaciones_en(&dir.path().join("conversaciones")))
        .con_runner(Arc::new(RunnerSenal {
            senal: Arc::clone(&senal),
        }))
        .construir();
    // La app real arranca conectada: sin cliente previo, la preparación
    // rebindea las conversaciones y cancela el turno que acaba de reservar.
    let _ = app.client().await;
    let (base, server) = levantar(app).await;

    let inicio = std::time::Instant::now();
    let primero = tokio::time::timeout(
        Duration::from_secs(2),
        enviar(&base, json!({"text": "hola"})),
    )
    .await
    .expect("el POST no debe esperar a tool_specs de la organización");
    assert_eq!(primero.status(), 200);
    assert!(
        inicio.elapsed() < Duration::from_secs(2),
        "la respuesta tiene que llegar dentro de la ventana del frente"
    );

    let segundo = enviar(&base, json!({"text": "segundo"})).await;
    assert_eq!(segundo.status(), 409, "la preparación ocupa el agente");
    assert_eq!(
        cuerpo_json(segundo).await["error"],
        "ya hay una ejecución del agente en curso"
    );

    let visto = turno_visto(&senal).await;
    assert_eq!(visto.org_tools, ["get_my_tasks"]);
    assert_eq!(visto.org_note, "");
    liberar(&senal).await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_org_resuelve_el_timbre_y_arranca_el_turno() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let senal = Arc::new(Senal::default());
    let timbre = DoorbellConfig {
        supabase_url: "https://org.example".to_owned(),
        ..DoorbellConfig::default()
    };
    let mut settings = ajustes(None);
    settings.agent.kind = "org".to_owned();
    let app = AppDePrueba::nuevo()
        .con_store(Box::new(ConSesion))
        .con_connector(Arc::new(ConectorCompartido(Arc::new(
            super::soporte::BackendDePrueba::nuevo().con_timbre(
                timbre,
                Duration::from_secs(3),
                false,
            ),
        ))))
        .con_settings(settings)
        .con_clave(Some("sk-12345678"))
        .con_conversaciones(conversaciones_en(&dir.path().join("conversaciones")))
        .con_runner(Arc::new(RunnerSenal {
            senal: Arc::clone(&senal),
        }))
        .construir();
    let (base, server) = levantar(app).await;

    let response = tokio::time::timeout(
        Duration::from_secs(2),
        enviar(&base, json!({"text": "hola"})),
    )
    .await
    .expect("el POST no debe esperar al timbre de la organización");
    assert_eq!(response.status(), 200);

    let visto = turno_visto(&senal).await;
    assert_eq!(visto.base_url, "https://org.example/functions/v1");
    assert!(visto.proveedor, "el cerebro resuelto lleva su proveedor");
    assert_eq!(visto.org_note, "");

    liberar(&senal).await;
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_org_sin_timbre_deja_el_error_visible_y_no_arranca_el_turno() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let senal = Arc::new(Senal::default());
    let mut settings = ajustes(None);
    settings.agent.kind = "org".to_owned();
    let app = AppDePrueba::nuevo()
        .con_store(Box::new(ConSesion))
        .con_connector(Arc::new(ConectorCompartido(Arc::new(
            super::soporte::BackendDePrueba::nuevo().con_timbre(
                DoorbellConfig::default(),
                Duration::ZERO,
                false,
            ),
        ))))
        .con_settings(settings)
        .con_clave(Some("sk-12345678"))
        .con_conversaciones(conversaciones_en(&dir.path().join("conversaciones")))
        .con_runner(Arc::new(RunnerSenal {
            senal: Arc::clone(&senal),
        }))
        .construir();
    let agente = app.agent().expect("la app lleva el agente");
    let (base, server) = levantar(app).await;

    let response = tokio::time::timeout(
        Duration::from_secs(2),
        enviar(&base, json!({"text": "hola"})),
    )
    .await
    .expect("un timbre vacío no puede tumbar el POST");
    assert_eq!(response.status(), 200);

    for _ in 0..50 {
        if !agente.ocupado() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !agente.ocupado(),
        "la preparación fallida dejó el agente ocupado"
    );
    assert!(
        agente.error().contains("aún no hay conexión con Oruscribe"),
        "el error explica la falla: {}",
        agente.error()
    );
    assert!(
        senal.visto.lock().expect("leer el turno").is_none(),
        "sin proveedor el turno no debe arrancar"
    );

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn send_con_preparacion_fallida_deja_nota_y_no_tumba_el_post() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    for (app, esperado) in [
        (
            AppDePrueba::nuevo()
                .con_store(Box::new(ConSesion))
                .con_connector(Arc::new(ConectorCompartido(Arc::new(
                    super::soporte::BackendDePrueba::nuevo().con_tool_specs_que_falla(),
                ))))
                .con_settings(ajustes(Some(dir.path())))
                .con_clave(Some("sk-12345678"))
                .con_conversaciones(conversaciones_en(&dir.path().join("conversaciones")))
                .construir(),
            "no pude leer las herramientas de Oruscribe",
        ),
        (
            app_sin_sesion(
                ajustes(Some(dir.path())),
                Some("sk-12345678"),
                conversaciones_en(&dir.path().join("conversaciones")),
                Arc::new(RunnerOk),
            ),
            "sin sesión de Oruscribe",
        ),
    ] {
        let senal = Arc::new(Senal::default());
        let app = app.with_agent(Arc::new(Agent::new(
            conversaciones_en(&dir.path().join("conversaciones")),
            Arc::new(ApprovalQueue::new()),
            Arc::new(RunnerSenal {
                senal: Arc::clone(&senal),
            }),
        )));
        let _ = app.client().await;
        let (base, server) = levantar(app).await;

        let response = enviar(&base, json!({"text": "hola"})).await;
        assert_eq!(response.status(), 200, "{esperado}");
        let visto = turno_visto(&senal).await;
        assert!(visto.org_tools.is_empty(), "{esperado}");
        assert!(
            visto.org_note.contains(esperado),
            "la nota explica la falla ({esperado}): {}",
            visto.org_note
        );

        liberar(&senal).await;
        server.abort();
        let _ = server.await;
    }
}

/// Cada test guarda sus sesiones en la carpeta de conversaciones del test.
fn guardar_sesion(dir: &Path, id: &str, titulo: &str, actualizada: &str) {
    let sesion = json!({
        "version": 1,
        "id": id,
        "title": titulo,
        "created": actualizada,
        "updated": actualizada,
        "messages": [{
            "Role": "user",
            "Content": "hola",
            "Images": null,
            "ToolCalls": null,
            "ToolCallID": ""
        }],
        "tokens_in": 7,
        "tokens_out": 3,
        "cost_usd": 0.5,
    });
    std::fs::create_dir_all(dir).expect("carpeta de conversaciones");
    std::fs::write(
        dir.join(format!("c-{id}.json")),
        serde_json::to_vec(&sesion).expect("serializar la sesión"),
    )
    .expect("escribir la sesión");
}

#[tokio::test]
async fn agente_view_expone_configuracion_y_listas_vacias() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let app = app_de_prueba(
        ajustes(Some(dir.path())),
        Some("sk-12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;

    let response = reqwest::Client::new()
        .get(format!("{base}/api/agent"))
        .send()
        .await
        .expect("pedir la vista");
    assert_eq!(response.status(), 200);
    afirmar_cabeceras(&response);
    let body = cuerpo_json(response).await;

    assert_eq!(body["configured"], true);
    assert_eq!(body["kind"], "openai");
    assert_eq!(body["base_url"], "https://api.openai.com/v1");
    assert_eq!(body["model"], "gpt-prueba");
    assert_eq!(body["mode"], "ask");
    assert_eq!(body["key_hint"], "5678");
    assert_eq!(body["running"], false);
    assert_eq!(body["folders"][0], dir.path().to_string_lossy().as_ref());
    assert_eq!(body["programs"][0], "git");
    assert_eq!(body["wake_enabled"], true);
    assert_eq!(body["wake_per_minute"], 3);
    assert_eq!(body["wake_per_day"], 20);
    assert_eq!(body["wake_tokens_per_day"], 20000);
    assert_eq!(body["voice_stt_url"], "http://127.0.0.1:9000/v1");
    for clave in [
        "messages",
        "steps",
        "approvals",
        "folders",
        "programs",
        "wake_log",
    ] {
        assert!(
            body[clave].is_array(),
            "{clave} debe ser una lista, no null: {body}"
        );
    }
    assert!(body.get("voice_stt_model").is_none(), "voz vacía omitida");
    assert!(body.get("cost_usd").is_none(), "costo cero omitido");
    assert!(body.get("last_error").is_none(), "error vacío omitido");

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn agente_view_org_sin_clave_y_pista_corta_no_filtran_secretos() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let mut settings = ajustes(None);
    settings.agent.kind = "org".to_owned();
    let app = app_de_prueba(
        settings,
        None,
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let body = cuerpo_json(
        reqwest::Client::new()
            .get(format!("{base}/api/agent"))
            .send()
            .await
            .expect("pedir la vista org"),
    )
    .await;
    assert_eq!(body["configured"], true, "org no necesita clave");
    assert_eq!(body["key_hint"], "");
    server.abort();
    let _ = server.await;

    let app = app_de_prueba(
        ajustes(None),
        Some("12345678"),
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let body = cuerpo_json(
        reqwest::Client::new()
            .get(format!("{base}/api/agent"))
            .send()
            .await
            .expect("pedir la vista"),
    )
    .await;
    assert_eq!(body["key_hint"], "", "ocho o menos no muestra pista");
    assert_eq!(body["configured"], true, "hay clave y modelo");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn proveedores_es_el_catalogo_ordenado() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let app = app_de_prueba(
        ajustes(None),
        None,
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let response = reqwest::Client::new()
        .get(format!("{base}/api/agent/providers"))
        .send()
        .await
        .expect("pedir proveedores");
    assert_eq!(response.status(), 200);
    afirmar_cabeceras(&response);
    let body = cuerpo_json(response).await;
    let proveedores = body.as_array().expect("lista de proveedores");
    assert!(!proveedores.is_empty(), "el catálogo no puede estar vacío");
    let nombres: Vec<&str> = proveedores
        .iter()
        .map(|proveedor| proveedor["name"].as_str().unwrap_or_default())
        .collect();
    let mut ordenados = nombres.clone();
    ordenados.sort_unstable();
    assert_eq!(nombres, ordenados, "el catálogo va ordenado por nombre");
    let openai = proveedores
        .iter()
        .find(|proveedor| proveedor["id"] == "openai")
        .expect("openai en el catálogo");
    assert_eq!(openai["supported"], true);
    assert_eq!(openai["base_url"], "https://api.openai.com/v1");
    assert!(
        openai.get("auth_bearer").is_none(),
        "auth_bearer falso se omite"
    );
    let google = proveedores
        .iter()
        .find(|proveedor| proveedor["id"] == "google")
        .expect("google en el catálogo");
    assert_eq!(google["supported"], false);
    assert!(
        google["reason"]
            .as_str()
            .is_some_and(|texto| !texto.is_empty()),
        "un proveedor sin adaptador explica por qué"
    );
    server.abort();
    let _ = server.await;
}

#[test]
fn diario_sin_archivo_responde_entries_vacio() {
    en_datos_aislados("agent::diario_sin_archivo_responde_entries_vacio", || {
        super::soporte::con_runtime(async {
            let dir = tempfile::tempdir().expect("carpeta temporal");
            let app = app_de_prueba(
                Settings::default(),
                None,
                conversaciones_en(&dir.path().join("conversaciones")),
                Arc::new(RunnerOk),
            );
            let (base, server) = levantar(app).await;
            let response = reqwest::Client::new()
                .get(format!("{base}/api/agent/journal"))
                .send()
                .await
                .expect("pedir el diario");
            assert_eq!(response.status(), 200);
            let body = cuerpo_json(response).await;
            assert!(
                body["entries"].as_array().is_some_and(Vec::is_empty),
                "sin diario la lista es vacía: {body}"
            );
            server.abort();
            let _ = server.await;
        });
    });
}

#[test]
fn reglas_y_revocar_usan_el_settings_temporal() {
    en_datos_aislados("agent::reglas_y_revocar_usan_el_settings_temporal", || {
        let datos = orus_config::data_dir();
        std::fs::create_dir_all(&datos).expect("carpeta de datos");
        std::fs::write(
            datos.join("settings.json"),
            serde_json::to_vec(&json!({
                "agent": {
                    "kind": "openai",
                    "model": "gpt-prueba",
                    "allow_rules": [{
                        "id": "abc",
                        "tool": "create_task",
                        "pattern": "tool",
                        "created_at": "2026-01-01T00:00:00Z"
                    }]
                }
            }))
            .expect("serializar ajustes"),
        )
        .expect("escribir ajustes");

        super::soporte::con_runtime(async {
            let dir = tempfile::tempdir().expect("carpeta temporal");
            let app = app_de_prueba(
                Settings::default(),
                None,
                conversaciones_en(&dir.path().join("conversaciones")),
                Arc::new(RunnerOk),
            );
            let (base, server) = levantar(app).await;
            let client = reqwest::Client::new();

            let body = cuerpo_json(
                client
                    .get(format!("{base}/api/agent/rules"))
                    .send()
                    .await
                    .expect("pedir reglas"),
            )
            .await;
            assert_eq!(body["rules"][0]["id"], "abc");
            assert_eq!(body["rules"][0]["tool"], "create_task");
            assert_eq!(body["rules"][0]["pattern"], "tool");
            assert!(body["rules"][0].get("note").is_none(), "note vacío omitido");
            assert!(body["rules"][0]["created_at"].is_string());

            let response = client
                .post(format!("{base}/api/agent/rules/revoke"))
                .json(&json!({"id": "abc"}))
                .send()
                .await
                .expect("revocar");
            assert_eq!(response.status(), 200);
            assert_eq!(cuerpo_json(response).await, json!({"ok": true}));

            let body = cuerpo_json(
                client
                    .get(format!("{base}/api/agent/rules"))
                    .send()
                    .await
                    .expect("pedir reglas vacías"),
            )
            .await;
            assert!(body["rules"].is_null(), "sin reglas el contrato es null");

            let response = client
                .post(format!("{base}/api/agent/rules/revoke"))
                .json(&json!({"id": "no-existe"}))
                .send()
                .await
                .expect("revocar inexistente");
            assert_eq!(response.status(), 404);
            assert_eq!(cuerpo_json(response).await["error"], "no existe la regla");

            let response = client
                .post(format!("{base}/api/agent/rules/revoke"))
                .json(&json!({"id": "   "}))
                .send()
                .await
                .expect("revocar sin id");
            assert_eq!(response.status(), 400);
            assert_eq!(
                cuerpo_json(response).await["error"],
                "falta el id de la regla"
            );

            server.abort();
            let _ = server.await;
        });
    });
}

#[tokio::test]
async fn cancelar_y_reset_responden_ok() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let app = app_de_prueba(
        ajustes(None),
        None,
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    for ruta in ["/api/agent/cancel", "/api/agent/reset"] {
        let response = reqwest::Client::new()
            .post(format!("{base}{ruta}"))
            .send()
            .await
            .expect("pedir la ruta");
        assert_eq!(response.status(), 200, "{ruta}");
        assert_eq!(cuerpo_json(response).await, json!({"ok": true}), "{ruta}");
    }
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn aprobaciones_y_aprobar_validan_sin_pendientes() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let app = app_de_prueba(
        ajustes(None),
        None,
        conversaciones_en(&dir.path().join("conversaciones")),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let client = reqwest::Client::new();

    let body = cuerpo_json(
        client
            .get(format!("{base}/api/agent/approvals"))
            .send()
            .await
            .expect("pedir aprobaciones"),
    )
    .await;
    assert!(body.as_array().is_some_and(Vec::is_empty));

    let response = client
        .post(format!("{base}/api/agent/approve"))
        .json(&json!({"id": ""}))
        .send()
        .await
        .expect("aprobar sin id");
    assert_eq!(response.status(), 400);
    assert_eq!(
        cuerpo_json(response).await["error"],
        "falta el id de la aprobación"
    );

    // `approve` es *bool: null se lee como false, no como error, y una
    // aprobación desconocida no deja pendientes.
    for cuerpo in [
        json!({"id": "ap-404", "approve": true, "remember": true}),
        json!({"id": "ap-null", "approve": null}),
    ] {
        let response = client
            .post(format!("{base}/api/agent/approve"))
            .json(&cuerpo)
            .send()
            .await
            .expect("aprobar desconocida");
        assert_eq!(response.status(), 200);
        assert!(
            cuerpo_json(response)
                .await
                .as_array()
                .is_some_and(Vec::is_empty),
            "una aprobación desconocida no deja pendientes"
        );
    }
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn conversaciones_listan_abren_y_borran() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let conversaciones_dir = dir.path().join("conversaciones");
    guardar_sesion(&conversaciones_dir, "1", "vieja", "2026-01-01T00:00:00Z");
    guardar_sesion(&conversaciones_dir, "2", "nueva", "2026-02-01T00:00:00Z");
    let app = app_de_prueba(
        Settings::default(),
        None,
        conversaciones_en(&conversaciones_dir),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let client = reqwest::Client::new();

    let body = cuerpo_json(
        client
            .get(format!("{base}/api/agent/conversations"))
            .send()
            .await
            .expect("listar conversaciones"),
    )
    .await;
    assert_eq!(body[0]["id"], "2", "la más reciente va primero");
    assert_eq!(body[0]["title"], "nueva");
    assert_eq!(body[0]["messages"], 1);
    assert!(body[0]["at"].is_string());

    let response = client
        .post(format!("{base}/api/agent/conversations/open"))
        .send()
        .await
        .expect("abrir sin cuerpo");
    assert_eq!(response.status(), 500, "body vacío es id vacío, no 400");
    assert_eq!(
        cuerpo_json(response).await["error"],
        "la sesión no tiene un id válido"
    );

    let response = client
        .post(format!("{base}/api/agent/conversations/open"))
        .json(&json!({"id": "1"}))
        .send()
        .await
        .expect("abrir conversación");
    assert_eq!(response.status(), 200);
    let body = cuerpo_json(response).await;
    assert_eq!(body["conv_id"], "1");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "hola");
    assert_eq!(body["tokens_in"], 7);
    assert_eq!(body["tokens_out"], 3);
    assert_eq!(body["cost_usd"], 0.5);

    let response = client
        .post(format!("{base}/api/agent/conversations/delete"))
        .json(&json!({"id": "", "all": false}))
        .send()
        .await
        .expect("borrar sin id");
    assert_eq!(response.status(), 400);
    assert_eq!(
        cuerpo_json(response).await["error"],
        "falta la conversación o la marca all"
    );

    let response = client
        .post(format!("{base}/api/agent/conversations/delete"))
        .json(&json!({"id": "1"}))
        .send()
        .await
        .expect("borrar conversación");
    assert_eq!(response.status(), 200);
    assert_eq!(cuerpo_json(response).await["conv_id"], "");

    let body = cuerpo_json(
        client
            .get(format!("{base}/api/agent/conversations"))
            .send()
            .await
            .expect("listar después de borrar"),
    )
    .await;
    assert_eq!(body.as_array().expect("lista").len(), 1);
    assert_eq!(body[0]["id"], "2", "la conversación borrada ya no aparece");

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn conversaciones_http_no_cruzan_usuarios_ni_organizaciones() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let conversaciones = conversaciones_en(&dir.path().join("conversaciones"));
    conversaciones.bind("usuario-a", "org-a").unwrap();
    guardar_sesion(
        &conversaciones.current_store().dir,
        "123",
        "secreta",
        "2026-01-01T00:00:00Z",
    );
    let app = app_de_prueba(
        Settings::default(),
        None,
        conversaciones.clone(),
        Arc::new(RunnerOk),
    );
    let (base, server) = levantar(app).await;
    let client = reqwest::Client::new();

    let lista = client
        .get(format!("{base}/api/agent/conversations"))
        .send()
        .await
        .expect("listar como dueño");
    assert_eq!(lista.status(), 200);
    assert_eq!(cuerpo_json(lista).await.as_array().unwrap().len(), 1);
    let abierta = client
        .post(format!("{base}/api/agent/conversations/open"))
        .json(&json!({"id": "123"}))
        .send()
        .await
        .expect("abrir como dueño");
    assert_eq!(abierta.status(), 200);

    conversaciones.bind("usuario-b", "org-a").unwrap();
    let lista = client
        .get(format!("{base}/api/agent/conversations"))
        .send()
        .await
        .expect("listar como otro usuario");
    assert_eq!(lista.status(), 200);
    assert!(cuerpo_json(lista).await.as_array().unwrap().is_empty());
    let abierta = client
        .post(format!("{base}/api/agent/conversations/open"))
        .json(&json!({"id": "123"}))
        .send()
        .await
        .expect("intentar abrir conversación ajena");
    assert_ne!(abierta.status(), 200, "abrió una conversación ajena");
    let borrada = client
        .post(format!("{base}/api/agent/conversations/delete"))
        .json(&json!({"id": "123"}))
        .send()
        .await
        .expect("intentar borrar conversación ajena");
    assert_eq!(borrada.status(), 200);

    conversaciones.bind("usuario-a", "org-a").unwrap();
    let lista = client
        .get(format!("{base}/api/agent/conversations"))
        .send()
        .await
        .expect("volver a listar como dueño");
    assert_eq!(
        cuerpo_json(lista).await.as_array().unwrap().len(),
        1,
        "otro usuario borró la conversación del dueño"
    );

    server.abort();
    let _ = server.await;
}

#[test]
fn undo_valida_y_deshace_en_datos_aislados() {
    en_datos_aislados("agent::undo_valida_y_deshace_en_datos_aislados", || {
        super::soporte::con_runtime(async {
            let dir = tempfile::tempdir().expect("carpeta temporal");
            let app = app_de_prueba(
                Settings::default(),
                None,
                conversaciones_en(&dir.path().join("conversaciones")),
                Arc::new(RunnerOk),
            );
            let (base, server) = levantar(app).await;
            let client = reqwest::Client::new();

            let response = client
                .post(format!("{base}/api/agent/undo"))
                .json(&json!({"n": 0}))
                .send()
                .await
                .expect("deshacer cero");
            assert_eq!(response.status(), 400);
            assert_eq!(
                cuerpo_json(response).await["error"],
                "falta el número de cambios a deshacer"
            );

            let response = client
                .post(format!("{base}/api/agent/undo"))
                .json(&json!({"n": 1}))
                .send()
                .await
                .expect("deshacer sin carpetas");
            assert_eq!(response.status(), 400);
            assert_eq!(
                cuerpo_json(response).await["error"],
                "no hay carpetas permitidas configuradas que existan; no puedo deshacer con seguridad"
            );
            server.abort();
            let _ = server.await;

            // Una carpeta permitida sin entradas: no hay nada que deshacer.
            let datos = orus_config::data_dir();
            let permitida = datos.join("permitida");
            std::fs::create_dir_all(&permitida).expect("carpeta permitida");
            let app = app_de_prueba(
                ajustes(Some(&permitida)),
                None,
                conversaciones_en(&dir.path().join("conversaciones")),
                Arc::new(RunnerOk),
            );
            let (base, server) = levantar(app).await;
            let response = client
                .post(format!("{base}/api/agent/undo"))
                .json(&json!({"n": 1}))
                .send()
                .await
                .expect("deshacer sin entradas");
            assert_eq!(response.status(), 400);
            assert_eq!(
                cuerpo_json(response).await["error"],
                "no hay nada que deshacer"
            );
            server.abort();
            let _ = server.await;

            // Una entrada del diario que creó un archivo: deshacer la borra.
            let archivo = permitida.join("archivo.txt");
            std::fs::write(&archivo, b"hola").expect("archivo a deshacer");
            let diario = datos.join("journal");
            std::fs::create_dir_all(&diario).expect("carpeta del diario");
            let entrada = json!({
                "id": "1",
                "path": archivo.to_string_lossy(),
                "existed": false,
                "backup": "",
                "sha_after": "",
                "size": 4,
                "when": "2026-01-01T00:00:00Z"
            });
            std::fs::write(
                diario.join("journal.jsonl"),
                format!(
                    "{}\n",
                    serde_json::to_string(&entrada).expect("serializar entrada")
                ),
            )
            .expect("escribir diario");
            let app = app_de_prueba(
                ajustes(Some(&permitida)),
                None,
                conversaciones_en(&dir.path().join("conversaciones")),
                Arc::new(RunnerOk),
            );
            let (base, server) = levantar(app).await;
            let response = client
                .post(format!("{base}/api/agent/undo"))
                .json(&json!({"n": 1, "force": true}))
                .send()
                .await
                .expect("deshacer");
            assert_eq!(response.status(), 200);
            assert_eq!(cuerpo_json(response).await, json!({"undone": 1}));
            assert!(!archivo.exists(), "deshacer borra el archivo nuevo");
            server.abort();
            let _ = server.await;
        });
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ocupado_responde_409_en_reset_undo_y_conversaciones() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let conversaciones_dir = dir.path().join("conversaciones");
    guardar_sesion(&conversaciones_dir, "123", "hola", "2026-01-01T00:00:00Z");
    let liberar_senal = Arc::new(Notify::new());
    let conversaciones = conversaciones_en(&conversaciones_dir);
    let agente = Arc::new(Agent::new(
        conversaciones.clone(),
        Arc::new(ApprovalQueue::new()),
        Arc::new(RunnerBloqueado {
            iniciado: Arc::new(Notify::new()),
            liberar: Arc::clone(&liberar_senal),
        }),
    ));
    let app = App::new(
        Box::new(SinSesion),
        ajustes(Some(dir.path())),
        Arc::new(SinRed),
        Arc::new(SinRed),
    )
    .with_conversations(Arc::new(conversaciones))
    .with_agent(Arc::clone(&agente));
    let (base, server) = levantar(app).await;

    let turno = tokio::spawn({
        let agente = Arc::clone(&agente);
        async move { agente.send("hola", turno_de_prueba()).await }
    });
    while !agente.busy() {
        tokio::task::yield_now().await;
    }

    let client = reqwest::Client::new();
    for (ruta, cuerpo) in [
        ("/api/agent/reset", json!({})),
        ("/api/agent/undo", json!({"n": 1})),
        ("/api/agent/conversations/open", json!({"id": "123"})),
        ("/api/agent/conversations/delete", json!({"id": "123"})),
    ] {
        let response = client
            .post(format!("{base}{ruta}"))
            .json(&cuerpo)
            .send()
            .await
            .expect("pedir ruta ocupada");
        assert_eq!(response.status(), 409, "{ruta}");
        assert_eq!(
            cuerpo_json(response).await["error"],
            "ya hay una ejecución del agente en curso",
            "{ruta}"
        );
    }

    liberar_senal.notify_one();
    assert!(
        turno.await.expect("unir el turno").is_ok(),
        "el turno de prueba termina"
    );
    server.abort();
    let _ = server.await;
}
