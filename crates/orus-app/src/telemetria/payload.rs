use chrono::Utc;
use rand::Rng as _;
use serde_json::{Map, Value, json};

use super::redaccion::{recortar, redactar_valor};
use super::{MAX_FRAMES_STACK, MAX_MENSAJE_CHARS, Miga};

pub(super) fn con_campo(extra: Value, clave: &str, valor: Value) -> Value {
    let mut mapa = match extra {
        Value::Object(mapa) => mapa,
        Value::Null => Map::new(),
        otro => {
            let mut mapa = Map::new();
            mapa.insert("value".to_owned(), otro);
            mapa
        }
    };
    mapa.insert(clave.to_owned(), valor);
    Value::Object(mapa)
}

pub(super) fn armar_payload(
    version: &str,
    category: &str,
    level: &str,
    message: &str,
    extra: Value,
    migas: &[Miga],
) -> Value {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill(&mut bytes);
    let event_id = hex::encode(bytes);

    let mut tags = Map::new();
    tags.insert(
        "os".to_owned(),
        Value::String(std::env::consts::OS.to_owned()),
    );
    tags.insert(
        "arch".to_owned(),
        Value::String(std::env::consts::ARCH.to_owned()),
    );
    tags.insert("category".to_owned(), Value::String(category.to_owned()));
    if let Ok(desktop) = std::env::var("XDG_CURRENT_DESKTOP")
        && !desktop.trim().is_empty()
    {
        tags.insert(
            "desktop".to_owned(),
            Value::String(recortar(desktop.trim(), 48)),
        );
    }
    if let Ok(session) = std::env::var("XDG_SESSION_TYPE")
        && !session.trim().is_empty()
    {
        tags.insert(
            "session_type".to_owned(),
            Value::String(recortar(session.trim(), 24)),
        );
    }

    let frames = extra
        .get("stacktrace")
        .and_then(|valor| valor.get("frames"))
        .and_then(Value::as_array)
        .filter(|frames| !frames.is_empty())
        .map(|frames| {
            let mut frames: Vec<Value> = frames.iter().take(MAX_FRAMES_STACK).cloned().collect();
            frames.reverse();
            frames
        });
    let mut extra_limpio = redactar_valor(extra);
    if let Some(mapa) = extra_limpio.as_object_mut() {
        mapa.remove("stacktrace");
    }
    for clave in ["kind", "status", "provider", "mcp_tool"] {
        let valor = match extra_limpio.get(clave) {
            Some(Value::String(texto)) if !texto.is_empty() => recortar(texto, 64),
            Some(Value::Number(numero)) => numero.to_string(),
            _ => continue,
        };
        tags.insert(clave.to_owned(), Value::String(valor));
    }
    let mensaje = recortar(message, MAX_MENSAJE_CHARS);
    let mut payload = json!({
        "event_id": event_id,
        "timestamp": Utc::now().to_rfc3339(),
        "platform": "native",
        "level": level,
        "release": format!("oruscribe-agente@{version}"),
        "environment": if cfg!(debug_assertions) { "debug" } else { "release" },
        "sdk": { "name": "oruscribe-sentry", "version": version },
        "logger": category,
        "tags": Value::Object(tags),
        "message": { "formatted": mensaje },
        "extra": extra_limpio,
    });
    if !migas.is_empty() {
        let valores: Vec<Value> = migas
            .iter()
            .map(|miga| {
                json!({
                    "timestamp": miga.at.to_rfc3339(),
                    "type": "default",
                    "level": "info",
                    "category": miga.category,
                    "message": miga.message,
                })
            })
            .collect();
        payload["breadcrumbs"] = json!({ "values": valores });
    }
    if let Some(frames) = frames {
        payload["exception"] = json!({
            "values": [{
                "type": "panic",
                "value": mensaje.clone(),
                "mechanism": { "type": "panic", "handled": false },
                "stacktrace": { "frames": frames }
            }]
        });
    }
    payload
}
