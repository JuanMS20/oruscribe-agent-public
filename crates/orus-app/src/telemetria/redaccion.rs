use serde_json::{Map, Value, json};

use super::{MAX_FRAMES_CRUDOS, MAX_FRAMES_STACK, MAX_MENSAJE_CHARS};

pub(super) fn redactar_valor(valor: Value) -> Value {
    match valor {
        Value::String(s) => Value::String(redactar_evento(&s)),
        Value::Array(items) => {
            Value::Array(items.into_iter().take(16).map(redactar_valor).collect())
        }
        Value::Object(map) => {
            let mut limpio = Map::new();
            for (k, v) in map.into_iter().take(16) {
                let k_low = k.to_ascii_lowercase();
                if k_low.contains("token")
                    || k_low.contains("secret")
                    || k_low.contains("key")
                    || k_low.contains("password")
                    || k_low.contains("passwd")
                    || k_low.contains("auth")
                    || k_low.contains("credential")
                    || k_low.contains("cookie")
                    || k_low.contains("signature")
                    || k_low.contains("sig")
                    || k_low.contains("code")
                {
                    limpio.insert(k, Value::String("***".to_owned()));
                } else {
                    limpio.insert(k, redactar_valor(v));
                }
            }
            Value::Object(limpio)
        }
        otro => otro,
    }
}

pub fn redactar_evento(texto: &str) -> String {
    let mut salida = texto.trim().to_owned();
    if salida.is_empty() {
        return salida;
    }
    salida = redactar_urls(&salida);
    salida = redactar_rutas(&salida);
    salida = redactar_pares(&salida);
    salida = redactar_formas(&salida);
    salida = redactar_portador(&salida);
    recortar(salida.trim(), MAX_MENSAJE_CHARS)
}

fn redactar_urls(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    let mut resto = texto;
    loop {
        let minusculas = resto.to_ascii_lowercase();
        let ini = match (minusculas.find("https://"), minusculas.find("http://")) {
            (Some(https), Some(http)) => https.min(http),
            (Some(https), None) => https,
            (None, Some(http)) => http,
            (None, None) => {
                out.push_str(resto);
                return out;
            }
        };
        let tras = &resto[ini..];
        let fin = tras
            .char_indices()
            .find(|(_, c)| es_delimitador_url(*c))
            .map(|(i, _)| i)
            .unwrap_or(tras.len());
        if let Ok(mut url) = reqwest::Url::parse(&tras[..fin]) {
            if !url.username().is_empty() || url.password().is_some() {
                let _ = url.set_username("***");
                let _ = url.set_password(Some("***"));
            }
            if url.query().is_some() {
                redactar_query(&mut url);
            }
            out.push_str(&resto[..ini]);
            out.push_str(url.as_ref());
            resto = &tras[fin..];
        } else {
            let prefijo = if minusculas[ini..].starts_with("https://") {
                8
            } else {
                7
            };
            out.push_str(&tras[..prefijo]);
            resto = &tras[prefijo..];
        }
    }
}

fn es_delimitador_url(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | ')' | ']' | '}')
}

fn redactar_query(url: &mut reqwest::Url) {
    let Some(query) = url.query().map(str::to_owned) else {
        return;
    };
    let crudos: Vec<&str> = query.split('&').collect();
    let sensibles: Vec<(String, bool)> = url
        .query_pairs()
        .map(|(clave, _)| {
            let sensible = clave_sensible(&clave);
            (clave.into_owned(), sensible)
        })
        .collect();
    let mut limpio = String::with_capacity(query.len());
    for (indice, (clave, sensible)) in sensibles.iter().enumerate() {
        if indice > 0 {
            limpio.push('&');
        }
        if *sensible {
            limpio.push_str(clave);
            limpio.push_str("=***");
        } else if let Some(crudo) = crudos.get(indice) {
            limpio.push_str(crudo);
        }
    }
    for crudo in crudos.iter().skip(sensibles.len()) {
        if !limpio.is_empty() {
            limpio.push('&');
        }
        limpio.push_str(crudo);
    }
    url.set_query(Some(&limpio));
}

fn clave_sensible(clave: &str) -> bool {
    let normalizada: String = clave
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "credential",
        "cookie",
        "signature",
        "sig",
        "apikey",
        "key",
        "auth",
        "code",
    ]
    .iter()
    .any(|sensible| normalizada.contains(sensible))
}

const CLAVES_SENSIBLES: &[&str] = &[
    "access_token",
    "refresh_token",
    "session_token",
    "id_token",
    "code_challenge",
    "code_verifier",
    "client_secret",
    "x-sentry-auth",
    "x-auth-token",
    "x-api-key",
    "authorization",
    "credentials",
    "credential",
    "password",
    "passwd",
    "signature",
    "apikey",
    "api_key",
    "api-key",
    "secret",
    "token",
    "cookie",
    "set-cookie",
    "code",
    "sig",
    "key",
    "auth",
];

fn redactar_rutas(texto: &str) -> String {
    let mut salida = texto.to_owned();
    for prefijo in [
        r"C:\\Users\\",
        r"C:\Users\",
        "C:/Users/",
        "/home/",
        "/Users/",
    ] {
        salida = reemplazar_usuario_ruta(&salida, prefijo);
    }
    salida = salida.replace("/root/", "<home>/");
    reemplazar_root_suelto(&salida)
}

fn reemplazar_usuario_ruta(texto: &str, prefijo: &str) -> String {
    let buscado = prefijo.to_ascii_lowercase();
    let mut out = String::with_capacity(texto.len());
    let mut resto = texto;
    while let Some(ini) = resto.to_ascii_lowercase().find(&buscado) {
        let tras = &resto[ini + prefijo.len()..];
        let fin = tras
            .find(['\\', '/', ' ', '"', '\'', ')', ',', ';', ']', '}'])
            .unwrap_or(tras.len());
        out.push_str(&resto[..ini]);
        out.push_str("<home>");
        resto = &tras[fin..];
    }
    out.push_str(resto);
    out
}

fn reemplazar_root_suelto(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    let mut resto = texto;
    while let Some(ini) = resto.find("/root") {
        let tras = &resto[ini + 5..];
        let suelto = tras.chars().next().is_none_or(|c| {
            !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '/' && c != '\\'
        });
        if suelto {
            out.push_str(&resto[..ini]);
            out.push_str("<home>");
        } else {
            out.push_str(&resto[..ini + 5]);
        }
        resto = tras;
    }
    out.push_str(resto);
    out
}

pub(super) fn redactar_pares(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    let mut resto = texto;
    while let Some((_, fin_clave)) = encontrar_clave(resto) {
        let cola = &resto[fin_clave..];
        let bytes = cola.as_bytes();
        let mut idx = 0;
        let mut separador = false;
        while idx < bytes.len() {
            match bytes[idx] {
                b'=' | b':' => {
                    separador = true;
                    idx += 1;
                }
                b' ' | b'\t' | b'"' | b'\'' if separador => idx += 1,
                _ => break,
            }
        }
        if !separador || idx == 0 || idx >= bytes.len() {
            out.push_str(&resto[..fin_clave]);
            resto = cola;
            continue;
        }
        let mut fin = idx;
        if matches!(bytes.get(fin), Some(b'"') | Some(b'\'')) {
            let comilla = bytes[fin];
            fin += 1;
            while fin < bytes.len() && bytes[fin] != comilla {
                fin += 1;
            }
            if fin < bytes.len() {
                fin += 1;
            }
        } else {
            while fin < bytes.len() && !es_delimitador_valor(bytes[fin]) {
                fin += 1;
            }
            let primero = &cola[idx..fin];
            if primero.eq_ignore_ascii_case("bearer") || primero.eq_ignore_ascii_case("basic") {
                let mut salto = fin;
                while salto < bytes.len() && matches!(bytes[salto], b' ' | b'\t') {
                    salto += 1;
                }
                while salto < bytes.len() && !es_delimitador_valor(bytes[salto]) {
                    salto += 1;
                }
                fin = salto;
            }
        }
        out.push_str(&resto[..fin_clave]);
        out.push_str(&cola[..idx]);
        out.push_str("***");
        resto = &cola[fin..];
    }
    out.push_str(resto);
    out
}

fn es_delimitador_valor(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'&' | b'"' | b'\'' | b',' | b';' | b')' | b'}' | b']' | b'\n'
    )
}

fn encontrar_clave(texto: &str) -> Option<(usize, usize)> {
    let minusculas = texto.to_ascii_lowercase();
    let mut mejor: Option<(usize, usize)> = None;
    for clave in CLAVES_SENSIBLES {
        let mut desde = 0;
        while let Some(rel) = minusculas[desde..].find(clave) {
            let ini = desde + rel;
            let fin = ini + clave.len();
            let antes = ini
                .checked_sub(1)
                .and_then(|i| texto.as_bytes().get(i))
                .copied();
            let despues = texto.as_bytes().get(fin).copied();
            if antes.is_none_or(|c| !c.is_ascii_alphanumeric() && c != b'_' && c != b'-')
                && despues.is_none_or(|c| matches!(c, b'=' | b':' | b' ' | b'\t' | b'"' | b'\''))
                && mejor.is_none_or(|(m, _)| ini < m)
            {
                mejor = Some((ini, fin));
            }
            desde = ini + 1;
        }
    }
    mejor
}

fn redactar_formas(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    let mut resto = texto;
    while let Some((ini, fin)) = encontrar_forma(resto) {
        out.push_str(&resto[..ini]);
        out.push_str("***");
        resto = &resto[fin..];
    }
    out.push_str(resto);
    out
}

fn encontrar_forma(texto: &str) -> Option<(usize, usize)> {
    let mut mejor = None;
    for (prefijo, minimo) in [("sk-", 12usize), ("syn_", 8), ("oru_", 8)] {
        let mut desde = 0;
        while let Some(rel) = texto[desde..].find(prefijo) {
            let ini = desde + rel;
            let fin = ini + prefijo.len() + consumir_valor(&texto[ini + prefijo.len()..]);
            let borde = ini == 0 || !texto.as_bytes()[ini - 1].is_ascii_alphanumeric();
            if borde && fin - ini >= prefijo.len() + minimo && mejor.is_none_or(|(m, _)| ini < m) {
                mejor = Some((ini, fin));
            }
            desde = ini + prefijo.len();
        }
    }
    let mut desde = 0;
    while let Some(rel) = texto[desde..].find("eyJ") {
        let ini = desde + rel;
        let borde = ini == 0 || !texto.as_bytes()[ini - 1].is_ascii_alphanumeric();
        if borde
            && let Some(fin) = fin_jwt(texto, ini)
            && mejor.is_none_or(|(m, _)| ini < m)
        {
            mejor = Some((ini, fin));
        }
        desde = ini + 3;
    }
    mejor
}

fn consumir_valor(texto: &str) -> usize {
    texto
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
        .count()
}

fn fin_jwt(texto: &str, ini: usize) -> Option<usize> {
    let mut cursor = ini + 3;
    for segmento in 0..3 {
        let comienzo = cursor;
        while cursor < texto.len() {
            let b = texto.as_bytes()[cursor];
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                cursor += 1;
            } else {
                break;
            }
        }
        if cursor - comienzo < 8 {
            return None;
        }
        if segmento < 2 {
            if texto.as_bytes().get(cursor) != Some(&b'.') {
                return None;
            }
            cursor += 1;
        }
    }
    Some(cursor)
}

fn redactar_portador(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    let mut resto = texto;
    while let Some(ini) = encontrar_portador(resto) {
        let tras = &resto[ini..];
        let fin = tras.find(char::is_whitespace).unwrap_or(tras.len());
        out.push_str(&resto[..ini]);
        out.push_str("***");
        resto = &tras[fin..];
    }
    out.push_str(resto);
    out
}

fn encontrar_portador(texto: &str) -> Option<usize> {
    let minusculas = texto.to_ascii_lowercase();
    let mut mejor = None;
    for palabra in ["bearer", "basic"] {
        let mut desde = 0;
        while let Some(rel) = minusculas[desde..].find(palabra) {
            let ini = desde + rel;
            let fin = ini + palabra.len();
            let borde = ini == 0 || !texto.as_bytes()[ini - 1].is_ascii_alphanumeric();
            if borde
                && texto
                    .as_bytes()
                    .get(fin)
                    .is_some_and(|c| c.is_ascii_whitespace())
            {
                let valor = fin + texto[fin..].len() - texto[fin..].trim_start().len();
                if valor < texto.len() && mejor.is_none_or(|m| valor < m) {
                    mejor = Some(valor);
                }
            }
            desde = ini + palabra.len();
        }
    }
    mejor
}

pub(super) fn frames_de_backtrace(texto: &str) -> Vec<Value> {
    let mut frames: Vec<Value> = Vec::new();
    for linea in texto.lines() {
        let linea = linea.trim();
        if linea.is_empty() || linea.starts_with("stack backtrace:") {
            continue;
        }
        if let Some(lugar) = linea.strip_prefix("at ") {
            let partes: Vec<&str> = lugar.rsplitn(3, ':').collect();
            if partes.len() == 3 {
                let columna = partes[0].parse::<u64>().ok();
                let fila = partes[1].parse::<u64>().ok();
                let archivo = redactar_evento(partes[2]);
                if let Some(ultimo) = frames.last_mut() {
                    ultimo["filename"] = json!(archivo);
                    ultimo["lineno"] = json!(fila);
                    ultimo["colno"] = json!(columna);
                } else if !archivo.is_empty() {
                    frames.push(json!({ "filename": archivo, "lineno": fila, "colno": columna }));
                }
            }
            continue;
        }
        let cuerpo = match linea.split_once(':') {
            Some((numero, resto))
                if !numero.is_empty()
                    && numero.len() <= 3
                    && numero.chars().all(|c| c.is_ascii_digit()) =>
            {
                resto.trim()
            }
            _ => linea,
        };
        if cuerpo.is_empty() || frames.len() >= MAX_FRAMES_CRUDOS {
            continue;
        }
        let funcion = redactar_evento(cuerpo);
        if !funcion.is_empty() && funcion != "***" {
            frames.push(json!({ "function": funcion }));
        }
    }
    frames
}

fn funcion_de_frame(frame: &Value) -> &str {
    frame.get("function").and_then(Value::as_str).unwrap_or("")
}

/// Quita del arranque del backtrace los frames del propio hook de pánico
/// (captura, `std::panicking`, `core::panicking`) para que el tope de frames
/// alcance al código de la app que falló.
pub(super) fn sin_internos_de_panico(frames: Vec<Value>) -> Vec<Value> {
    let marcas = [
        "rust_begin_unwind",
        "core::panicking::",
        "std::panicking::",
        "std::backtrace::",
        "orus_app::telemetria::",
        "instalar_hook_panic",
    ];
    let ultimo_interno = frames.iter().take(24).rposition(|frame| {
        marcas
            .iter()
            .any(|marca| funcion_de_frame(frame).contains(marca))
    });
    let desde = ultimo_interno.map_or(0, |indice| indice + 1);
    frames
        .into_iter()
        .skip(desde)
        .take(MAX_FRAMES_STACK)
        .collect()
}

pub(super) fn recortar(texto: &str, max_chars: usize) -> String {
    let mut out: String = texto.chars().take(max_chars).collect();
    if texto.chars().count() > max_chars {
        out.push('…');
    }
    out
}
