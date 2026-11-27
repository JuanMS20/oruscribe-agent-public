use std::sync::Arc;

use serde_json::Value;

use super::Telemetry;

pub(super) struct Vuelo {
    tel: Arc<Telemetry>,
    motivo: &'static str,
    activo: bool,
}

impl Vuelo {
    pub(super) fn nuevo(tel: &Arc<Telemetry>) -> Self {
        Self {
            tel: Arc::clone(tel),
            motivo: "envío cancelado",
            activo: true,
        }
    }

    pub(super) fn cerrar(mut self, resultado: Result<(), String>) {
        self.activo = false;
        self.tel.registrar_resultado(resultado);
    }
}

impl Drop for Vuelo {
    fn drop(&mut self) {
        if self.activo {
            self.tel.registrar_resultado(Err(self.motivo.to_owned()));
        }
    }
}

pub(super) async fn enviar_payload(
    http: Option<reqwest::Client>,
    url: String,
    auth: String,
    payload: Value,
) -> Result<(), String> {
    let Some(cliente) = http else {
        return Err("cliente HTTP no disponible".to_owned());
    };
    let respuesta = cliente
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-Sentry-Auth", auth)
        .json(&payload)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let estado = respuesta.status();
    if estado.is_success() {
        Ok(())
    } else {
        Err(format!("Sentry respondió {estado}"))
    }
}
