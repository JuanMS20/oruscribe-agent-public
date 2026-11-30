#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;

use super::redaccion::{redactar_pares, redactar_valor};
use super::*;

const JWT: &str =
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

/// Servidor HTTP de una sola respuesta: devuelve (DSN, peticiones, hilo).
fn mock_sentry(estado: &'static str) -> (String, Receiver<String>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock sentry");
    let puerto = listener.local_addr().expect("addr").port();
    let (tx, rx) = mpsc::channel();
    let hilo = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = vec![0u8; 8192];
        let n = stream.read(&mut buf).expect("read");
        let _ = stream.write_all(estado.as_bytes());
        let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
    });
    let dsn = format!("http://pub123key@127.0.0.1:{puerto}/77");
    (dsn, rx, hilo)
}

fn dsn(dsn: &str) -> SentryDsn {
    SentryDsn::parse(dsn).expect("DSN mock")
}

#[test]
fn parsea_dsn_y_redacta_secretos_y_rutas_de_usuario() {
    let dsn =
        SentryDsn::parse("https://abc123def@o4501.ingest.us.sentry.io/98765").expect("DSN válido");
    assert_eq!(
        dsn.store_url,
        "https://o4501.ingest.us.sentry.io/api/98765/store/"
    );
    assert!(dsn.auth_header("0.8.3").contains("sentry_key=abc123def"));
    assert!(SentryDsn::parse("http://remote.example/42").is_none());
    assert!(SentryDsn::parse("https://abc@host/no-num").is_none());

    assert_eq!(
        redactar_pares("api_key=abc&sig=zzz9999999"),
        "api_key=***&sig=***"
    );
    let bruto = format!(
        r"GET https://api.proveedor.test/v1/models?api_key=sk-proj-XYZ1234567890abc&sig=zzz9999999 falló: Authorization: Basic dXNlcjpwYXNz en {} y /root/.ssh/id_rsa con `syn_abc123def456` y {}",
        r"C:\\Users\\Osman\\Documents", JWT
    );
    let limpio = redactar_evento(&bruto);
    for (secreto, que) in [
        ("Osman", "usuario"),
        ("XYZ1234567890abc", "clave"),
        ("zzz9999999", "firma"),
        ("dXNlcjpwYXNz", "basic"),
        ("syn_abc123def456", "token"),
        ("SflKxwRJSMeKKF2", "JWT"),
        ("/root/", "/root"),
    ] {
        assert!(!limpio.contains(secreto), "filtró {que}: {limpio}");
    }
    assert!(limpio.contains("api_key=***"), "{limpio}");
    assert!(limpio.contains("Authorization: ***"), "{limpio}");
    assert!(limpio.contains("<home>"), "no sustituyó home: {limpio}");

    let con_url = redactar_evento(
        "GET https://usuario:claveSecreta@example.test/ruta?accessToken=valorOpaco&apiToken=otroSecreto&keep=visible falló",
    );
    assert!(
        !con_url.contains("claveSecreta"),
        "filtró userinfo: {con_url}"
    );
    assert!(
        !con_url.contains("valorOpaco"),
        "filtró accessToken: {con_url}"
    );
    assert!(
        !con_url.contains("otroSecreto"),
        "filtró apiToken: {con_url}"
    );
    assert!(
        con_url.contains("keep=visible"),
        "redactó de más: {con_url}"
    );

    let codificada = redactar_evento("https://example.test/?access%54oken=claveCodificada");
    assert!(
        !codificada.contains("claveCodificada"),
        "filtró clave con nombre codificado: {codificada}"
    );

    let oauth = redactar_evento("cb?code=secret123&id_token=otroSecreto456 Bearer abcdef123456");
    assert!(!oauth.contains("secret123"), "filtró code: {oauth}");
    assert!(
        !oauth.contains("otroSecreto456"),
        "filtró id_token: {oauth}"
    );
    assert!(!oauth.contains("abcdef123456"), "filtró bearer: {oauth}");

    let anidado = redactar_valor(serde_json::json!({
        "api_key": "abc123secreto",
        "nested": [{ "sig": "firma123456", "ok": "visible" }]
    }));
    assert_eq!(anidado["api_key"], "***");
    assert_eq!(anidado["nested"][0]["sig"], "***");
    assert_eq!(anidado["nested"][0]["ok"], "visible");
}

#[test]
fn una_palabra_sensible_sin_valor_no_frena_la_redaccion_del_resto() {
    for (entrada, secreto) in [
        ("auth failed password=hunter2xyz", "hunter2xyz"),
        (
            "key was rejected client_secret: s3cretvalue9",
            "s3cretvalue9",
        ),
        ("token expired, cookie=sesion-abc-123", "sesion-abc-123"),
    ] {
        let salida = redactar_evento(entrada);
        assert!(!salida.contains(secreto), "{entrada} -> {salida}");
    }
}

/// Cupo de errores: 10 por hora con deduplicación en 5 min; los avisos tienen
/// su propio cupo y no le quitan sitio a los errores.
#[test]
fn tope_de_diez_por_hora_y_deduplicacion() {
    let tel = Telemetry::new(true, "0.8.3", Some(dsn("http://pub@127.0.0.1:9/42")));

    assert!(
        tel.preparar_envio("ui.mic", "error", "NotAllowedError", Value::Null)
            .is_some()
    );
    assert!(
        tel.preparar_envio("ui.mic", "error", "NotAllowedError", Value::Null)
            .is_none(),
        "el duplicado en 5 min no debe enviarse"
    );

    for i in 1..=9 {
        assert!(
            tel.preparar_envio("ui.js", "error", &format!("fallo-{i}"), Value::Null)
                .is_some()
        );
    }
    assert!(
        tel.preparar_envio("ui.js", "error", "fallo-11", Value::Null)
            .is_none(),
        "el evento 11 en la misma hora debe frenarse"
    );
    assert!(tel.recent().len() >= 11);

    let tel = Telemetry::new(true, "0.8.3", Some(dsn("http://pub@127.0.0.1:9/42")));
    let avisos = (0..30)
        .filter(|i| {
            tel.preparar_envio("watch.bell", "warning", &format!("corte {i}"), Value::Null)
                .is_some()
        })
        .count();
    assert_eq!(avisos, MAX_AVISOS_POR_HORA);
    assert!(
        tel.preparar_envio("agent.chat", "error", "el chat falló", Value::Null)
            .is_some(),
        "el error de chat quedó sin cupo por culpa de los avisos"
    );
}

/// La entrega es asíncrona y respeta el apagado; los fallos HTTP se
/// contabilizan como salud «fallando».
#[test]
fn envia_a_sentry_respeta_apagado_y_contabiliza_fallos() {
    let (dsn_ok, rx, hilo) = mock_sentry("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
    let tel = Telemetry::new(false, "0.8.3", Some(dsn(&dsn_ok)));

    tel.report_text("shell.browser", "error", "no abre");
    assert!(rx.try_recv().is_err(), "apagada no debe enviar nada");

    tel.set_enabled(true);
    tel.report_text(
        "shell.browser",
        "error",
        r"xdg-open falló en /home/osman/app",
    );
    tel.flush(Duration::from_secs(3));
    let recibido = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("mock sentry recibió el POST");
    hilo.join().expect("hilo servidor");

    assert!(
        recibido.starts_with("POST /api/77/store/ HTTP/1.1"),
        "{recibido}"
    );
    let lower = recibido.to_lowercase();
    assert!(lower.contains("x-sentry-auth: sentry"), "{recibido}");
    assert!(lower.contains("sentry_key=pub123key"), "{recibido}");
    assert!(recibido.contains("oruscribe-agente@0.8.3"), "{recibido}");
    assert!(recibido.contains("<home>"), "{recibido}");
    assert!(!recibido.contains("osman"), "{recibido}");
    assert_eq!(tel.entrega().entregados, 1);
    assert_eq!(tel.salud(), SaludTelemetria::Configurada);

    let (dsn_malo, _rx, hilo) =
        mock_sentry("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
    let tel = Telemetry::new(true, "0.8.3", Some(dsn(&dsn_malo)));
    tel.report_text("shell.update", "error", "fallo de actualización");
    tel.flush(Duration::from_secs(3));
    hilo.join().expect("hilo servidor");
    assert_eq!(tel.entrega().fallos, 1);
    assert_eq!(tel.salud(), SaludTelemetria::Fallando);

    assert_eq!(
        Telemetry::new(false, "0.8.3", Some(dsn("http://pub@127.0.0.1:9/42"))).salud(),
        SaludTelemetria::Local
    );
    assert_eq!(
        Telemetry::new(true, "0.8.3", None).salud(),
        SaludTelemetria::Local
    );
}

/// El hook de pánico espera la entrega, pero un servidor colgado no puede
/// bloquearlo más allá del plazo.
#[test]
fn reporte_de_panico_no_bloquea_mas_alla_del_plazo() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock sentry");
    let puerto = listener.local_addr().expect("addr").port();
    let (aceptado_tx, aceptado_rx) = mpsc::channel::<()>();
    let (liberar_tx, liberar_rx) = mpsc::channel::<()>();
    let srv = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        aceptado_tx.send(()).expect("avisar petición aceptada");
        liberar_rx.recv().expect("liberar conexión");
        drop(stream);
    });
    let tel = Telemetry::new(
        true,
        "0.8.3",
        Some(dsn(&format!("http://pub@127.0.0.1:{puerto}/88"))),
    );
    let inicio = std::time::Instant::now();
    tel.report_panic_con_plazo("boom", Duration::from_millis(120));
    let transcurrido = inicio.elapsed();
    aceptado_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("la petición llegó");
    assert!(
        transcurrido < Duration::from_secs(2),
        "el hook esperó demasiado: {transcurrido:?}"
    );
    assert_eq!(tel.entrega().fallos, 1);
    assert!(tel.entrega().ultimo_error.contains("timeout"));
    assert_eq!(tel.salud(), SaludTelemetria::Fallando);
    liberar_tx.send(()).expect("liberar el mock");
    srv.join().expect("hilo servidor");

    let (dsn_ok, rx, hilo) = mock_sentry("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
    let tel = Telemetry::new(true, "0.8.3", Some(dsn(&dsn_ok)));
    tel.report_panic_con_plazo("boom", Duration::from_secs(2));
    let recibido = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("POST recibido");
    hilo.join().expect("hilo servidor");
    assert!(
        recibido.contains("\"category\":\"shell.panic\""),
        "{recibido}"
    );
    assert!(recibido.contains("stacktrace"), "{recibido}");
    assert_eq!(tel.entrega().entregados, 1);
}

#[test]
fn payload_lleva_stacktrace_cuando_hay_frames() {
    let bruto = "stack backtrace:\n   0: orus_app::agent::run\n             at /root/proyecto/src/agent.rs:12:5\n";
    let frames = frames_de_backtrace(bruto);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["function"], "orus_app::agent::run");
    assert_eq!(frames[0]["filename"], "<home>/proyecto/src/agent.rs");
    assert_eq!(frames[0]["lineno"], 12);

    let payload = armar_payload(
        "0.8.3",
        "shell.panic",
        "fatal",
        "boom",
        serde_json::json!({ "stacktrace": { "frames": frames } }),
        &[],
    );
    assert_eq!(payload["platform"], "native");
    assert_eq!(
        payload["exception"]["values"][0]["stacktrace"]["frames"][0]["function"],
        "orus_app::agent::run"
    );
    assert_eq!(
        payload["exception"]["values"][0]["mechanism"]["handled"],
        false
    );
    let sin = armar_payload("0.8.3", "ui.mic", "error", "boom", Value::Null, &[]);
    assert!(sin.get("exception").is_none());
    assert!(sin.get("breadcrumbs").is_none());
}
