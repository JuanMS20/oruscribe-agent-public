//! Rutas del espacio de trabajo: lecturas, escrituras de tareas y mensajes,
//! metas, periodos, captura, avisos, reacciones y contexto.
//!
//! El backend de prueba devuelve datos conocidos y anota lo que recibió; la
//! costura `GitLog` se inyecta. No hay red real, repos reales, llavero ni
//! variables de entorno.

use std::sync::Arc;

use super::soporte::{
    AppDePrueba, BackendDePrueba, GitLogDePrueba, afirmar_error, afirmar_ok, app_con, levantar,
    levantar_api,
};
use chrono::{DateTime, Duration, Local, TimeZone, Utc};
use orus_api::{Api, GitLog};
use orus_app::{App, TaskStatus};
use serde_json::json;

fn app_sin_sesion() -> App {
    AppDePrueba::nuevo().construir()
}

async fn pedir(base: &str, ruta: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{base}{ruta}"))
        .send()
        .await
        .expect("petición")
}

async fn pedir_post(base: &str, ruta: &str, cuerpo: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}{ruta}"))
        .header("content-type", "application/json")
        .body(cuerpo.to_owned())
        .send()
        .await
        .expect("petición")
}

fn git_log_feliz() -> Arc<GitLogDePrueba> {
    Arc::new(GitLogDePrueba::default())
}

async fn levantar_captura(
    app: App,
    git_log: Arc<dyn GitLog>,
) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    levantar_api(Api::with_git_log(Arc::new(app), git_log)).await
}

#[tokio::test]
async fn lecturas_devuelven_su_clave_y_los_vacios_son_listas() {
    let backend = Arc::new(BackendDePrueba::de_lectura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    for (ruta, clave, campo, valor) in [
        ("/api/tasks", "tasks", "id", "t1"),
        ("/api/rooms", "rooms", "room_id", "r1"),
        ("/api/goals", "goals", "id", "g1"),
        ("/api/periods", "periods", "id", "p1"),
        ("/api/decisions", "decisions", "id", "d1"),
        ("/api/team", "teams", "id", "tm1"),
    ] {
        let cuerpo = afirmar_ok(pedir(&base, ruta).await).await;
        assert_eq!(cuerpo[clave][0][campo], valor, "{ruta}");
    }

    let cuerpo = afirmar_ok(pedir(&base, "/api/tasks/files?task=t1").await).await;
    assert_eq!(cuerpo["files"][0]["file_name"], "informe.pdf");
    assert_eq!(cuerpo["comments"]["u1"][0]["body"], "bien");

    let cuerpo = afirmar_ok(pedir(&base, "/api/goals/detail?id=g1").await).await;
    assert_eq!(cuerpo["goal"]["id"], "g1");
    assert_eq!(cuerpo["linked_tasks"], json!([]));

    let cuerpo = afirmar_ok(pedir(&base, "/api/alerts").await).await;
    assert_eq!(cuerpo["alerts"][1]["id"], "a2");
    assert_eq!(cuerpo["unread"], 1);
    let cuerpo = afirmar_ok(pedir(&base, "/api/mentions").await).await;
    assert_eq!(cuerpo["mentions"][0]["id"], "n1");
    assert_eq!(cuerpo["unread"], 1);

    let backend = Arc::new(BackendDePrueba::vacio());
    let (base, _server) = levantar(app_con(backend)).await;
    let cuerpo = afirmar_ok(pedir(&base, "/api/tasks/files?task=t1").await).await;
    assert_eq!(cuerpo["files"], json!([]));
    assert_eq!(cuerpo["comments"], json!({}));
    for (ruta, clave) in [("/api/alerts", "alerts"), ("/api/mentions", "mentions")] {
        let cuerpo = afirmar_ok(pedir(&base, ruta).await).await;
        assert_eq!(cuerpo[clave], json!([]), "{ruta}");
        assert_eq!(cuerpo["unread"], 0, "{ruta}");
    }
}

#[tokio::test]
async fn buscar_tareas_y_mensajes_paginados_normalizan_los_parametros() {
    let backend = Arc::new(BackendDePrueba::de_lectura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    let cuerpo = afirmar_ok(pedir(&base, "/api/tasks/search?q=factura&status=blocked").await).await;
    assert_eq!(cuerpo["tasks"][0]["title"], "encontrada");
    assert_eq!(backend.status().as_deref(), Some("blocked"));

    // El contrato ignora el error de ParseStatus: 200 y sin filtro.
    let cuerpo = afirmar_ok(pedir(&base, "/api/tasks/search?q=&status=basura").await).await;
    assert_eq!(cuerpo["tasks"][0]["id"], "t2");
    assert_eq!(backend.status().as_deref(), Some("basura"));

    for (ruta, esperado) in [
        ("/api/messages?room=r1", 0),
        ("/api/messages?room=r1&offset=basura", 0),
        ("/api/messages?room=r1&offset=-3", 0),
        ("/api/messages?room=r1&offset=100", 100),
    ] {
        let cuerpo = afirmar_ok(pedir(&base, ruta).await).await;
        assert_eq!(cuerpo["messages"][0]["id"], "m1", "{ruta}");
        assert_eq!(cuerpo["has_more"], true, "{ruta}");
        assert_eq!(cuerpo["next_offset"], 50, "{ruta}");
        assert_eq!(backend.offset(), Some(esperado), "{ruta}");
    }
}

#[tokio::test]
async fn actividad_prefiere_days_y_descarta_since_invalido() {
    let backend = Arc::new(BackendDePrueba::de_lectura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    let cuerpo = afirmar_ok(pedir(&base, "/api/activity?days=basura").await).await;
    assert_eq!(cuerpo["events"][0]["title"], "avance");
    let hace = Utc::now() - backend.since().expect("since");
    assert!(
        (hace.num_seconds() - 7 * 86_400).abs() < 120,
        "un days inválido debe caer a 7 días: {hace:?}"
    );

    let _ = afirmar_ok(pedir(&base, "/api/activity?days=30&since=basura").await).await;
    let hace = Utc::now() - backend.since().expect("since");
    assert!(
        (hace.num_seconds() - 30 * 86_400).abs() < 120,
        "un since inválido no debe descartar days: {hace:?}"
    );

    let _ =
        afirmar_ok(pedir(&base, "/api/activity?days=30&since=2026-01-02T03:04:05Z").await).await;
    let esperado = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
        .expect("fecha")
        .with_timezone(&Utc);
    assert_eq!(
        backend.since(),
        Some(esperado),
        "un since válido debe pisar days"
    );
}

#[tokio::test]
async fn parametros_vacios_son_400_antes_de_la_sesion() {
    let (base, _server) = levantar(app_sin_sesion()).await;
    for (ruta, texto) in [
        ("/api/tasks/files?task=", "falta la tarea"),
        ("/api/messages?room=", "falta la sala"),
        ("/api/goals/detail?id=", "falta la meta"),
    ] {
        let cuerpo = afirmar_error(pedir(&base, ruta).await, 400).await;
        assert_eq!(cuerpo["error"], texto, "{ruta}");
    }
}

#[tokio::test]
async fn tareas_se_crean_cambian_y_comentan() {
    let backend = Arc::new(BackendDePrueba::de_escritura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/tasks",
            r#"{"title":"Nueva","description":"desc"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(cuerpo["task"]["id"], "t-creada");
    assert_eq!(cuerpo["task"]["title"], "Nueva");
    assert_eq!(
        backend
            .tarea_creada
            .lock()
            .expect("tarea creada")
            .as_ref()
            .expect("tarea")
            .description,
        "desc"
    );

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/tasks/status",
            r#"{"id":"t1","status":"blocked","note":"espero firma"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(cuerpo["progress"]["goal_pct"], 42.5);
    assert_eq!(cuerpo["progress"]["progress_reminder"], "quedan dos");
    {
        let visto = backend.estado_cambiado.lock().expect("estado");
        let (id, estado, nota) = visto.as_ref().expect("estado");
        assert_eq!(id, "t1");
        assert_eq!(estado, &TaskStatus::Blocked);
        assert_eq!(nota, "espero firma");
    }

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/tasks/files/comment",
            r#"{"task":"t1","update":"u1","body":"bien"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.comentario_creado.lock().expect("comentario");
        let (tarea, update, body) = visto.as_ref().expect("comentario");
        assert_eq!(
            (tarea.as_str(), update.as_str(), body.as_str()),
            ("t1", "u1", "bien")
        );
    }
}

#[tokio::test]
async fn mensajes_eligen_sala_directo_o_avisan() {
    let backend = Arc::new(BackendDePrueba::de_escritura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/messages",
            r#"{"room":"r1","body":"hola","replyTo":"m0"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.mensaje_sala.lock().expect("sala");
        let (sala, body, reply) = visto.as_ref().expect("sala");
        assert_eq!(
            (sala.as_str(), body.as_str(), reply.as_str()),
            ("r1", "hola", "m0")
        );
    }

    let cuerpo =
        afirmar_ok(pedir_post(&base, "/api/messages", r#"{"to":"u2","body":"directo"}"#).await)
            .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.mensaje_directo.lock().expect("directo");
        let (to, body, reply) = visto.as_ref().expect("directo");
        assert_eq!(
            (to.as_str(), body.as_str(), reply.as_str()),
            ("u2", "directo", "")
        );
    }

    let cuerpo = afirmar_error(
        pedir_post(&base, "/api/messages", r#"{"body":"hola"}"#).await,
        400,
    )
    .await;
    assert_eq!(cuerpo["error"], "falta la sala o la persona");
    let cuerpo = afirmar_error(pedir_post(&base, "/api/messages", "{}").await, 400).await;
    assert_eq!(cuerpo["error"], "el mensaje está vacío");
}

#[tokio::test]
async fn marcar_lecturas_pasa_el_valor() {
    let backend = Arc::new(BackendDePrueba::de_escritura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    let cuerpo = afirmar_ok(pedir_post(&base, "/api/rooms/read", r#"{"room":"r1"}"#).await).await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(
        backend
            .sala_marcada
            .lock()
            .expect("sala marcada")
            .as_deref(),
        Some("r1")
    );

    let cuerpo =
        afirmar_ok(pedir_post(&base, "/api/alerts/read", r#"{"ids":["a1","a2"]}"#).await).await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(
        backend
            .alertas_leidas_ids
            .lock()
            .expect("alertas")
            .as_deref(),
        Some(&["a1".to_owned(), "a2".to_owned()][..])
    );

    let cuerpo =
        afirmar_ok(pedir_post(&base, "/api/mentions/read", r#"{"ids":["m1"]}"#).await).await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(
        backend
            .menciones_leidas_ids
            .lock()
            .expect("menciones")
            .as_deref(),
        Some(&["m1".to_owned()][..])
    );

    // Sin `ids`, el backend recibe un arreglo vacío, no null.
    let cuerpo = afirmar_ok(pedir_post(&base, "/api/alerts/read", "{}").await).await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(
        backend
            .alertas_leidas_ids
            .lock()
            .expect("alertas")
            .as_deref(),
        Some(&[][..])
    );
}

#[tokio::test]
async fn errores_de_cuerpo_tope_y_sin_sesion() {
    let backend = Arc::new(BackendDePrueba::de_escritura());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    // El cuerpo vacío se lee como `{}`: la sala queda vacía y la ruta responde.
    let cuerpo = afirmar_ok(pedir_post(&base, "/api/rooms/read", "").await).await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(
        backend
            .sala_marcada
            .lock()
            .expect("sala marcada")
            .as_deref(),
        Some("")
    );

    let cuerpo = afirmar_error(pedir_post(&base, "/api/tasks", "no-json").await, 400).await;
    assert!(
        cuerpo["error"]
            .as_str()
            .is_some_and(|texto| !texto.is_empty()),
        "el error de JSON debe traer texto: {cuerpo}"
    );

    let grande = format!(r#"{{"title":"{}"}}"#, "x".repeat(1 << 20));
    let cuerpo = afirmar_error(pedir_post(&base, "/api/tasks", &grande).await, 413).await;
    assert_eq!(
        cuerpo["error"],
        "el cuerpo de la petición pasa del máximo de la ruta"
    );
    assert_eq!(cuerpo["code"], "cuerpo_grande");

    let (base, _server) = levantar(app_sin_sesion()).await;
    let cuerpo = afirmar_error(pedir_post(&base, "/api/messages", "{}").await, 400).await;
    assert_eq!(cuerpo["error"], "el mensaje está vacío");

    // El estado desconocido se parsea antes de pedir el cliente: 500, no 401.
    let cuerpo = afirmar_error(
        pedir_post(&base, "/api/tasks/status", r#"{"id":"t1","status":"x"}"#).await,
        500,
    )
    .await;
    assert_eq!(cuerpo["error"], "estado desconocido: \"x\"");
}

#[tokio::test]
async fn metas_y_periodos_pasan_el_cuerpo_al_backend() {
    let backend = Arc::new(BackendDePrueba::de_captura());
    let (base, _server) = levantar_captura(app_con(Arc::clone(&backend)), git_log_feliz()).await;

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/goals",
            r#"{"title":"Nueva meta","description":"detalle","weight":2.5}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(cuerpo["goal"]["id"], "g-nueva");
    assert_eq!(cuerpo["goal"]["title"], "Nueva meta");
    assert_eq!(cuerpo["goal"]["pct"], 12.5);
    {
        let visto = backend.meta_creada.lock().expect("meta");
        let meta = visto.as_ref().expect("meta");
        assert_eq!(meta.title, "Nueva meta");
        assert_eq!(meta.description, "detalle");
        assert_eq!(meta.weight, 2.5);
    }

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/periods",
            r#"{"name":"Sprint 1","start_date":"2026-11-01","end_date":"2026-11-15","kind":"sprint"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(cuerpo["period"]["id"], "p-nuevo");
    assert_eq!(cuerpo["period"]["name"], "Sprint 1");
    {
        let visto = backend.periodo_creado.lock().expect("periodo");
        let periodo = visto.as_ref().expect("periodo");
        assert_eq!(
            (periodo.name.as_str(), periodo.kind.as_str()),
            ("Sprint 1", "sprint")
        );
    }
}

#[tokio::test]
async fn captura_propone_aplica_y_usa_siete_dias_locales_por_defecto() {
    let backend = Arc::new(BackendDePrueba::de_captura());
    let git_log = git_log_feliz();
    let (base, _server) = levantar_captura(
        app_con(Arc::clone(&backend)),
        Arc::clone(&git_log) as Arc<dyn GitLog>,
    )
    .await;

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/capture/propose",
            r#"{"folder":"  C:\\repo  ","since":"2026-11-01"}"#,
        )
        .await,
    )
    .await;
    // El digest va en el nivel superior y sin `ok`.
    assert_eq!(cuerpo["digest_id"], "d-1");
    assert_eq!(cuerpo["expires_at"], "2026-11-14T00:00:00Z");
    assert_eq!(cuerpo["candidates"], json!([]));
    assert!(
        cuerpo["skipped"].is_null(),
        "skipped debe ser null: {cuerpo}"
    );
    assert_eq!(cuerpo["next_step"], "elige los candidatos");
    assert!(cuerpo.get("ok").is_none(), "el digest no lleva ok");
    {
        let visto = git_log.visto();
        let (carpeta, since) = visto.as_ref().expect("git_log");
        assert_eq!(carpeta, "  C:\\repo  ");
        assert_eq!(
            since,
            &Some(
                Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0)
                    .single()
                    .expect("fecha")
            ),
            "la fecha explícita se parsea como medianoche UTC"
        );
    }
    {
        let visto = backend.digest_propuesto.lock().expect("propuesta");
        let (since, sources) = visto.as_ref().expect("propuesta");
        assert_eq!(since, "2026-11-01");
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].name, "repo");
    }

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/capture/apply",
            r#"{"digest":"d-1","accept":["c1","c2"]}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    assert_eq!(cuerpo["result"], "Listo: 2 candidatos");
    {
        let visto = backend.digest_aplicado.lock().expect("aplicado");
        let (digest, accept) = visto.as_ref().expect("aplicado");
        assert_eq!(digest, "d-1");
        assert_eq!(accept, &["c1".to_owned(), "c2".to_owned()]);
    }

    let cuerpo = afirmar_error(
        pedir_post(&base, "/api/capture/apply", r#"{"digest":"d-1"}"#).await,
        500,
    )
    .await;
    assert_eq!(cuerpo["error"], "no hay nada seleccionado");

    // Sin `since`, la fecha local de hace 7 días.
    let antes = Local::now() - Duration::days(7);
    let cuerpo =
        afirmar_ok(pedir_post(&base, "/api/capture/propose", r#"{"folder":"C:\\repo"}"#).await)
            .await;
    let despues = Local::now() - Duration::days(7);
    assert_eq!(cuerpo["digest_id"], "d-1");
    let esperado1 = antes.format("%Y-%m-%d").to_string();
    let esperado2 = despues.format("%Y-%m-%d").to_string();
    {
        let visto = backend.digest_propuesto.lock().expect("propuesta");
        let (since, _) = visto.as_ref().expect("propuesta");
        assert!(
            since == &esperado1 || since == &esperado2,
            "since {since} no es la fecha local de hace 7 días ({esperado1} o {esperado2})"
        );
    }
    let visto = git_log.visto();
    let (_, since) = visto.as_ref().expect("git_log");
    let esperado = Utc::now() - Duration::days(7);
    assert!(
        (since.expect("since") - esperado).num_seconds().abs() <= 60,
        "git_log recibió {since:?}, se esperaba cerca de {esperado}"
    );
}

#[tokio::test]
async fn captura_valida_y_avisa_si_la_carpeta_no_existe() {
    let backend = Arc::new(BackendDePrueba::de_captura());
    let git_log = git_log_feliz();
    let (base, _server) = levantar_captura(
        app_con(Arc::clone(&backend)),
        Arc::clone(&git_log) as Arc<dyn GitLog>,
    )
    .await;

    for (cuerpo, esperado) in [
        (r#"{"folder":""}"#, "falta la carpeta del repositorio"),
        (r#"{"folder":"   "}"#, "falta la carpeta del repositorio"),
        (
            r#"{"folder":"C:\\repo","since":"2026-13-01"}"#,
            "la fecha no es válida",
        ),
    ] {
        let error =
            afirmar_error(pedir_post(&base, "/api/capture/propose", cuerpo).await, 400).await;
        assert_eq!(error["error"], esperado);
    }
    assert!(
        git_log.visto().is_none(),
        "git_log no debe llamarse cuando la validación falla"
    );
    assert!(
        backend
            .digest_propuesto
            .lock()
            .expect("propuesta")
            .is_none(),
        "el backend no debe llamarse cuando la validación falla"
    );

    let git_log: Arc<dyn GitLog> = Arc::new(GitLogDePrueba::que_falla());
    let (base, _server) = levantar_captura(app_sin_sesion(), git_log).await;
    let cuerpo = afirmar_error(
        pedir_post(
            &base,
            "/api/capture/propose",
            r#"{"folder":"C:\\no-existe"}"#,
        )
        .await,
        500,
    )
    .await;
    assert_eq!(cuerpo["error"], "esa carpeta no existe: C:\\no-existe");
}

#[tokio::test]
async fn avisos_reacciones_y_contexto_pasan_los_textos() {
    let backend = Arc::new(BackendDePrueba::de_captura());
    let (base, _server) = levantar_captura(app_con(Arc::clone(&backend)), git_log_feliz()).await;

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/alerts/send",
            r#"{"type":"blocker","message":"freno","team":"t1","user":""}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.aviso_enviado.lock().expect("aviso");
        let (tipo, mensaje, equipo, persona) = visto.as_ref().expect("aviso");
        assert_eq!(
            (
                tipo.as_str(),
                mensaje.as_str(),
                equipo.as_str(),
                persona.as_str()
            ),
            ("blocker", "freno", "t1", "")
        );
    }

    for (cuerpo, esperado, estado) in [
        (
            r#"{"type":"otro","message":"x","team":"t1"}"#,
            "tipo de aviso desconocido",
            400,
        ),
        (
            r#"{"type":"info","message":"x"}"#,
            "elige a quién va el aviso",
            400,
        ),
        // El mensaje vacío lo rechaza el backend: 500, no 400.
        (
            r#"{"type":"info","message":"","team":"t1"}"#,
            "el aviso está vacío",
            500,
        ),
    ] {
        let cuerpo =
            afirmar_error(pedir_post(&base, "/api/alerts/send", cuerpo).await, estado).await;
        assert_eq!(cuerpo["error"], esperado);
    }

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/messages/react",
            r#"{"message":"m1","emoji":"ok"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.reaccion_enviada.lock().expect("reacción");
        let (mensaje, emoji) = visto.as_ref().expect("reacción");
        assert_eq!((mensaje.as_str(), emoji.as_str()), ("m1", "ok"));
    }
    let cuerpo = afirmar_error(
        pedir_post(&base, "/api/messages/react", r#"{"message":"m1"}"#).await,
        500,
    )
    .await;
    assert_eq!(cuerpo["error"], "reacción incompleta");

    let cuerpo = afirmar_ok(
        pedir_post(
            &base,
            "/api/context",
            r#"{"focus":"  foco  ","mood":"on_track","notes":"nota"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.contexto_actualizado.lock().expect("contexto");
        let (foco, animo, notas) = visto.as_ref().expect("contexto");
        assert_eq!(
            (foco.as_str(), animo.as_str(), notas.as_str()),
            ("  foco  ", "on_track", "nota")
        );
    }
    let cuerpo = afirmar_error(pedir_post(&base, "/api/context", "{}").await, 500).await;
    assert_eq!(cuerpo["error"], "no hay nada que actualizar");
}
