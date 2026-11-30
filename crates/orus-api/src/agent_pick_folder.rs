//! Selector de carpetas del agente.
//!
//! El selector es una costura (`Api::with_pick_folder`): el servidor headless
//! la cablea con `--pick-folder` y el borde sin selector responde 400
//! sin selector. La ruta sale con limpieza léxica.
//! Cancelar no es un fallo: el trait devuelve `Ok(None)` y el borde responde
//! 200 sin `path`, que es lo que `app.js` ya espera (`if (!r.path) return`).
//!
//! Sin selector nativo (Linux) el cuerpo puede traer `path`: la ruta que la
//! persona escribe a mano en el formulario. Se valida con la misma regla que
//! las carpetas permitidas y se
//! devuelve limpia; es el respaldo cross-platform del selector.

use std::path::Path;
use std::sync::Arc;

use axum::Extension;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;

use crate::{ErrorRuta, decode, write_err, write_json};

/// Lo que el borde usa para pedir una carpeta.
/// `Ok(None)` es el usuario que cerró el diálogo sin elegir.
pub trait PickFolder: Send + Sync {
    fn elegir(&self) -> Result<Option<String>, String>;
}

/// Cuerpo opcional de la ruta: `path` escrito a mano cuando no hay selector
/// nativo. Vacío o ausente conserva el contrato de siempre (selector o 400).
#[derive(Deserialize)]
struct Cuerpo {
    #[serde(default)]
    path: String,
}

pub(crate) async fn seleccionar(
    Extension(selector): Extension<Option<Arc<dyn PickFolder>>>,
    body: Body,
) -> Response {
    let cuerpo: Cuerpo = match decode(body).await {
        Ok(cuerpo) => cuerpo,
        Err(error) => return write_err(error),
    };
    let manual = cuerpo.path;
    let resultado = tokio::task::spawn_blocking(move || ruta(selector.as_deref(), &manual)).await;
    match resultado {
        Ok(Ok(Some(ruta))) => write_json(StatusCode::OK, &serde_json::json!({"path": ruta})),
        Ok(Ok(None)) => write_json(StatusCode::OK, &serde_json::json!({})),
        Ok(Err(error)) => write_err(error),
        Err(error) => write_err(ErrorRuta::Lectura(format!(
            "selector interrumpido: {error}"
        ))),
    }
}

/// La ruta elegida, con limpieza léxica en el
/// selector. `Ok(None)` es una cancelación, no un error.
/// El error del selector es un 500.
/// Una ruta manual no abre el diálogo: se valida y se devuelve tal cual.
pub(crate) fn ruta(
    selector: Option<&dyn PickFolder>,
    manual: &str,
) -> Result<Option<String>, ErrorRuta> {
    let manual = manual.trim();
    let elegida = if manual.is_empty() {
        let Some(selector) = selector else {
            return Err(ErrorRuta::Invalido(
                "el selector de carpetas no está disponible aquí".to_owned(),
            ));
        };
        match selector.elegir().map_err(ErrorRuta::Lectura)? {
            Some(ruta) => ruta,
            None => return Ok(None),
        }
    } else {
        carpeta_manual(manual)?
    };
    let limpia = orus_config::clean_path(Path::new(&elegida))
        .display()
        .to_string();
    Ok(Some(if limpia.is_empty() {
        // Una ruta vacía se limpia a ".".
        ".".to_owned()
    } else {
        limpia
    }))
}

/// Respaldo cross-platform: la ruta escrita a mano tiene que poder ser una
/// carpeta permitida: absoluta, existente y carpeta, como.
fn carpeta_manual(manual: &str) -> Result<String, ErrorRuta> {
    if manual.starts_with("\\\\") || manual.starts_with("//") {
        return Err(ErrorRuta::Invalido(
            "no se permiten rutas de red (UNC) en las carpetas permitidas".to_owned(),
        ));
    }
    let ruta = Path::new(manual);
    if !ruta.is_absolute() {
        return Err(ErrorRuta::Invalido(
            "cada carpeta permitida tiene que ser una ruta absoluta".to_owned(),
        ));
    }
    if !ruta.is_dir() {
        return Err(ErrorRuta::Invalido(format!(
            "la carpeta no existe o no es una carpeta: {manual}"
        )));
    }
    Ok(manual.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    struct Rota;
    impl PickFolder for Rota {
        fn elegir(&self) -> Result<Option<String>, String> {
            Err("no se pudo abrir el diálogo".to_owned())
        }
    }

    #[test]
    fn pick_folder_sin_selector_responde_400() {
        let error = ruta(None, "").expect_err("sin selector no hay carpeta");
        assert!(matches!(
            error,
            ErrorRuta::Invalido(ref texto)
                if texto == "el selector de carpetas no está disponible aquí"
        ));
    }

    #[test]
    fn pick_folder_el_error_del_selector_es_500() {
        let error = ruta(Some(&Rota), "").expect_err("el selector roto no devuelve ruta");
        assert!(matches!(
            error,
            ErrorRuta::Lectura(ref texto) if texto == "no se pudo abrir el diálogo"
        ));
    }
}
