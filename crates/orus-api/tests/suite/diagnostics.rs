//! `GET /api/diagnostics`.
//!
//! El texto no sale del equipo y no lleva nombres ni claves. Estos tests fijan
//! las líneas, el orden y la redacción; el error crudo de sesión se arma con
//! una conexión fallida real.

use std::sync::Arc;
use std::time::Duration;

use super::soporte::{
    AppDePrueba, ConSesion, SecretosQueFalla, SinRedConError, Timbre, con_runtime, levantar_api,
};
use orus_api::{Api, BellStatus};
use orus_app::App;
use orus_config::Settings;
use serde_json::Value;

/// Una app que falla al conectar: deja `Estado::last_error` con el texto de
/// `SinRedConError` y `status = failed`, como la restauración del contrato.
async fn app_fallida(error: &str) -> App {
    let mut app = App::new(
        Box::new(ConSesion),
        Settings::default(),
        Arc::new(SinRedConError(error.to_owned())),
        Arc::new(SinRedConError(error.to_owned())),
    );
    app.set_connect_backoff(Duration::ZERO);
    let _ = app.client().await;
    app
}

fn api(app: App, version: &str, timbre: Option<Arc<dyn BellStatus>>) -> Api {
    let api = Api::new(Arc::new(app)).with_version(version.to_owned());
    match timbre {
        Some(timbre) => api.with_bell_status(timbre),
        None => api,
    }
}

async fn texto(base: &str) -> String {
    let response = reqwest::Client::new()
        .get(format!("{base}/api/diagnostics"))
        .send()
        .await
        .expect("pedir diagnóstico");
    assert_eq!(response.status(), 200, "el diagnóstico nunca es un 500");
    assert_eq!(
        response.headers()["content-type"],
        "application/json; charset=utf-8"
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body: Value =
        serde_json::from_str(&response.text().await.expect("leer el cuerpo")).expect("JSON válido");
    body["text"]
        .as_str()
        .expect("texto del diagnóstico")
        .to_owned()
}

fn sistema_esperado() -> String {
    let arch = if cfg!(target_arch = "x86_64") {
        "amd64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "386"
    } else {
        std::env::consts::ARCH
    };
    format!("Sistema: {}/{}", std::env::consts::OS, arch)
}

#[test]
fn diagnostico_completo_con_error_de_sesion_y_timbre() {
    con_runtime(async {
        let app = app_fallida("sin red").await;
        assert_eq!(app.last_error_sesion(), "sin red");
        let (base, server) = levantar_api(api(
            app,
            "1.2.3",
            Some(Arc::new(Timbre {
                encendido: true,
                error: "timbre roto".to_owned(),
            })),
        ))
        .await;

        let completo = texto(&base).await;
        assert!(
            completo.contains("session.connect: sin red"),
            "el fallo de sesión debe quedar en los eventos locales: {completo}"
        );
        for linea in [
            "Oruscribe Agente 1.2.3",
            &sistema_esperado(),
            "Motor: Rust",
            "Estado de la sesión: failed",
            "Avatares: 0 cargados",
            "Timbre: timbre roto",
            "Último error de sesión: sin red",
            "Agente: en reposo",
            "Conversación abierta: no",
            "Despertar: 0 eventos en cola, 0 ejecuciones hoy, 0 tokens hoy",
            "Telemetría: local (sin consentimiento o sin DSN configurado).",
            "Sin telemetría: este texto no sale de este equipo salvo que lo pegues tú.",
        ] {
            assert!(completo.contains(linea), "falta «{linea}»: {completo}");
        }
        #[cfg(windows)]
        assert!(
            completo.contains("Sistema: windows/amd64"),
            "el diagnóstico usa windows/amd64: {completo}"
        );

        server.abort();
        let _ = server.await;
    });
}

#[test]
fn diagnostico_tacha_los_secretos_del_error() {
    let clave = "sk-".to_owned() + &"a".repeat(24);
    let token = "syn_".to_owned() + &"b".repeat(16);
    let error = format!("falló con {clave} y {token}");
    con_runtime(async {
        let app = app_fallida(&error).await;
        let (base, server) = levantar_api(api(app, "0.0.0-test", None)).await;

        let texto = texto(&base).await;
        assert!(
            texto.contains("Último error de sesión: falló con *** y ***"),
            "el error crudo se conserva y se tacha: {texto}"
        );
        assert!(!texto.contains(&clave), "la clave salió en el diagnóstico");
        assert!(
            !texto.contains("syn_"),
            "el token salió en el diagnóstico: {texto}"
        );

        server.abort();
        let _ = server.await;
    });
}

#[test]
fn diagnostico_no_usa_el_error_del_llavero() {
    con_runtime(async {
        // El agente está en reposo y su `Agent::error()` vacío; el llavero sí
        // falla. `agent_view().last_error` traería "llavero roto" y no debe
        // aparecer (`agent.rs:1313-1318`).
        let app = AppDePrueba::nuevo()
            .con_secretos(Arc::new(SecretosQueFalla))
            .construir();
        let (base, server) = levantar_api(api(app, "0.0.0-test", None)).await;

        let texto = texto(&base).await;
        assert!(texto.contains("Agente: en reposo"), "{texto}");
        assert!(texto.contains("Conversación abierta: no"), "{texto}");
        assert!(
            !texto.contains("llavero roto"),
            "el diagnóstico mezcló el error del llavero: {texto}"
        );
        assert!(
            !texto.contains("Último error del agente"),
            "sin error del agente no va la línea: {texto}"
        );

        server.abort();
        let _ = server.await;
    });
}

#[test]
fn diagnostico_sin_agente_ni_sesion_no_inventa_lineas() {
    con_runtime(async {
        let app = App::new(
            Box::new(super::soporte::SinSesion),
            Settings::default(),
            Arc::new(super::soporte::SinRed),
            Arc::new(super::soporte::SinRed),
        );
        let (base, server) = levantar_api(api(app, "", None)).await;

        let texto = texto(&base).await;
        assert!(texto.starts_with("Oruscribe Agente \n"), "{texto}");
        assert!(texto.contains("Estado de la sesión: logged_out"), "{texto}");
        assert!(texto.contains("Timbre: sin errores"), "{texto}");
        assert!(texto.contains("Agente: en reposo"), "{texto}");
        assert!(!texto.contains("Último error de sesión"), "{texto}");
        assert!(!texto.contains("Último error del agente"), "{texto}");
        assert!(texto.ends_with("salvo que lo pegues tú.\n"), "{texto}");

        server.abort();
        let _ = server.await;
    });
}

#[test]
fn app_new_aisla_telemetria_del_singleton_global() {
    let compartida = orus_app::Telemetry::compartida();
    let antes = compartida.salud();
    let app = App::new(
        Box::new(super::soporte::SinSesion),
        Settings::default(),
        Arc::new(super::soporte::SinRed),
        Arc::new(super::soporte::SinRed),
    );
    assert!(
        !Arc::ptr_eq(&app.telemetry(), &compartida),
        "App::new no debe mutar ni compartir Telemetry::compartida()"
    );
    assert_eq!(compartida.salud(), antes);
    assert_eq!(app.telemetry().salud(), orus_app::SaludTelemetria::Local);
}
