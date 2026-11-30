//! Cliente de la Messages API de Anthropic.
//!
//! Incluye los tipos, `Chat`, `resumen` y la traducción de mensajes y
//! herramientas. El SSE vive en [`crate::anthropic_stream`].

use std::fmt;

use async_trait::async_trait;
use orus_core::{Message, ToolCall};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ProviderError, SIN_RESPUESTA};
// La costura de `openai.rs`: validación, cliente HTTP, lectura acotada, bucle de
// reintento y redacción se escriben una sola vez. Cada proveedor conserva su
// clausura de cabeceras.
use crate::openai::{
    RetryDelay, cliente_http, cliente_http_stream, enviar_con_reintentos, error_de_stream,
    procesar_respuesta, resumen, validar_base,
};
use crate::types::{ChatReply, ChatRequest, Provider, ToolSpec};

/// Cabecera `anthropic-version` que este adaptador habla.
const VERSION_ANTHROPIC: &str = "2023-06-01";
/// La API exige `max_tokens`; ningún ajuste de ventana lo cambia.
const MAX_TOKENS_DEFECTO: i64 = 4096;

/// Habla con la Messages API de Anthropic.
///
/// Los campos son públicos: la fábrica arma el cliente una vez y
/// las pruebas sustituyen la espera.
pub struct Anthropic {
    pub base_url: String,
    pub api_key: String,
    pub client: reqwest::Client,
    pub retry_delay: Option<RetryDelay>,
    /// Cero usa [`MAX_TOKENS_DEFECTO`].
    pub max_tokens: i64,
    /// Manda la clave como `Authorization: Bearer` en vez de `x-api-key`.
    pub auth_bearer: bool,
}

impl fmt::Debug for Anthropic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // La clave nunca se imprime, ni siquiera al depurar.
        f.debug_struct("Anthropic")
            .field("base_url", &self.base_url)
            .field("api_key", &"***")
            .field("retry_delay", &self.retry_delay.is_some())
            .field("max_tokens", &self.max_tokens)
            .field("auth_bearer", &self.auth_bearer)
            .finish()
    }
}

impl Anthropic {
    /// Crea el proveedor con el cliente de fábrica: 120 s y sin redirects.
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            client: cliente_http()?,
            retry_delay: None,
            max_tokens: 0,
            auth_bearer: false,
        })
    }

    /// Tope de tokens de la respuesta, con el valor por defecto de la API.
    /// `limite`.
    pub(crate) fn limite(&self) -> i64 {
        if self.max_tokens > 0 {
            self.max_tokens
        } else {
            MAX_TOKENS_DEFECTO
        }
    }

    /// El pedido nunca supera el tope propio del proveedor.
    fn limite_pedido(&self, solicitado: i64) -> i64 {
        if solicitado > 0 {
            self.limite().min(solicitado)
        } else {
            self.limite()
        }
    }

    /// Manda la conversación al proveedor y devuelve su respuesta.
    ///
    /// Con `on_delta` pide el SSE y
    /// devuelve cada fragmento; sin él espera la respuesta entera.
    pub async fn chat(&self, req: ChatRequest) -> Result<ChatReply, ProviderError> {
        let base = validar_base(&self.base_url)?;
        let (system, messages) = convertir_mensajes_anthropic(&req.messages);
        let con_herramientas = !req.tools.is_empty();
        let max_tokens = self.limite_pedido(req.max_output_tokens);
        let cuerpo = AnthRequest {
            model: req.model.clone(),
            max_tokens,
            system,
            messages,
            tools: con_herramientas.then(|| convertir_herramientas(&req.tools)),
            tool_choice: con_herramientas.then_some(AnthChoice { kind: "auto" }),
            // `omitempty`: sin delta el campo no viaja y el pedido es el de
            // T2.6a.
            stream: req.on_delta.is_some().then_some(true),
        };
        let payload = serde_json::to_vec(&cuerpo).map_err(|error| {
            ProviderError::local(format!("no se pudo armar la petición: {error}"))
        })?;
        let url = reqwest::Url::parse(&format!("{base}/v1/messages")).map_err(|error| {
            ProviderError::local(format!("no se pudo armar la petición: {error}"))
        })?;

        let respuesta = self.enviar(url, &payload, req.on_delta.is_some()).await?;
        match req.on_delta.as_deref() {
            Some(on_delta) => self.procesar_stream(respuesta, on_delta, max_tokens).await,
            None => self.procesar(respuesta, max_tokens).await,
        }
    }

    /// Con `on_delta` el status no 2xx se trata antes de abrir el SSE: El contrato lee
    /// el cuerpo acotado y devuelve el código con lo que alcanzó a leer
    async fn procesar_stream(
        &self,
        respuesta: reqwest::Response,
        on_delta: &(dyn Fn(&str) + Send + Sync),
        max_tokens: i64,
    ) -> Result<ChatReply, ProviderError> {
        let status = respuesta.status().as_u16();
        if status / 100 != 2 {
            return Err(error_de_stream(respuesta, |datos| resumen(datos, &self.api_key)).await);
        }
        crate::anthropic_stream::leer_stream(respuesta, self, on_delta, max_tokens).await
    }

    /// Reintenta solo lo pasajero: 429, 5xx y fallos de transporte. El bucle
    /// vive en `openai.rs`; esta clausura conserva la cabecera de Anthropic.
    ///
    /// Aplicado por
    /// `Chat`.
    async fn enviar(
        &self,
        url: reqwest::Url,
        payload: &[u8],
        con_stream: bool,
    ) -> Result<reqwest::Response, ProviderError> {
        // En streaming el plazo es por lectura: un stream sano puede durar
        // más que el plazo total del cliente de respuestas completas (#93).
        let cliente = if con_stream {
            cliente_http_stream()?
        } else {
            self.client.clone()
        };
        enviar_con_reintentos(
            || {
                let peticion = cliente
                    .post(url.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .header("anthropic-version", VERSION_ANTHROPIC)
                    .body(payload.to_vec());
                if self.auth_bearer {
                    peticion.header(AUTHORIZATION, format!("Bearer {}", self.api_key))
                } else {
                    peticion.header("x-api-key", self.api_key.as_str())
                }
            },
            self.retry_delay.as_ref(),
        )
        .await
    }

    /// Lee el cuerpo, comprueba el tamaño y delega el parseo.
    ///
    /// El orden importa: el contrato prefiere el error
    /// de tamaño aunque el status no sea 2xx.
    async fn procesar(
        &self,
        respuesta: reqwest::Response,
        max_tokens: i64,
    ) -> Result<ChatReply, ProviderError> {
        let datos = procesar_respuesta(respuesta, |datos| resumen(datos, &self.api_key)).await?;
        self.leer_respuesta(&datos, max_tokens)
    }

    /// Lee una respuesta 2xx completa.
    fn leer_respuesta(&self, datos: &[u8], max_tokens: i64) -> Result<ChatReply, ProviderError> {
        let respuesta: AnthRespuesta = serde_json::from_slice(datos).map_err(|error| {
            ProviderError::local(format!("respuesta del proveedor inválida: {error}"))
        })?;
        if let Some(error) = &respuesta.error
            && !error.message.is_empty()
        {
            return Err(ProviderError::local(format!(
                "el proveedor devolvió un error: {}",
                resumen(error.message.as_bytes(), &self.api_key)
            )));
        }
        // El contrato acepta `content: null` como slice nil: también es "sin respuesta".
        let contenido = respuesta.content.as_deref().unwrap_or_default();
        if contenido.is_empty() {
            return Err(ProviderError::local(SIN_RESPUESTA));
        }

        let mut texto = String::new();
        let mut llamadas = Vec::new();
        for (indice, bloque) in contenido.iter().enumerate() {
            match bloque.kind.as_str() {
                "text" => texto.push_str(&bloque.text),
                "tool_use" => {
                    // `null` o ausente es la herramienta sin argumentos.
                    llamadas.push(ToolCall::desde_valor(
                        &bloque.id,
                        &bloque.name,
                        bloque.input.clone().unwrap_or(Value::Null),
                        indice,
                    ));
                }
                _ => {}
            }
        }

        // Un 200 con solo bloques de tipo desconocido (o texto vacío) tampoco
        // es una respuesta: el turno no puede cerrarse en blanco (issue #93).
        if texto.is_empty() && llamadas.is_empty() {
            return Err(ProviderError::local(SIN_RESPUESTA));
        }

        // El contrato acepta `usage: null` como el struct cero.
        let usage = respuesta.usage.unwrap_or_default();
        let reply = ChatReply {
            message: Message {
                role: "assistant".to_owned(),
                content: texto,
                images: None,
                // El contrato deja `nil` sin tool_use: `None`, no
                // `Some(vec![])`; esa asimetría es la del stream (D28).
                tool_calls: (!llamadas.is_empty()).then_some(llamadas),
                tool_call_id: String::new(),
            },
            prompt_tokens: usage.input_tokens,
            completion_tokens: usage.output_tokens,
        };
        if respuesta.stop_reason == "max_tokens" {
            // El texto llegó incompleto: devolverlo como respuesta entera haría
            // creer que el modelo terminó. D24: la parcial viaja en el error.
            return Err(
                ProviderError::local(error_respuesta_cortada(max_tokens)).con_parcial(reply)
            );
        }
        Ok(reply)
    }
}

#[async_trait]
impl Provider for Anthropic {
    async fn chat(&self, req: ChatRequest) -> Result<ChatReply, ProviderError> {
        Anthropic::chat(self, req).await
    }
}

pub(crate) fn error_respuesta_cortada(max_tokens: i64) -> String {
    format!(
        "la respuesta se cortó al llegar al límite de {max_tokens} tokens; pide una respuesta más corta o continúa en otro mensaje"
    )
}

fn convertir_mensajes_anthropic(msgs: &[Message]) -> (String, Vec<AnthMessage>) {
    let mut sistema = String::new();
    let mut out: Vec<AnthMessage> = Vec::new();
    let mut i = 0;
    while i < msgs.len() {
        let m = &msgs[i];
        match m.role.as_str() {
            "system" => {
                let texto = m.content.trim();
                if !texto.is_empty() {
                    if !sistema.is_empty() {
                        sistema.push_str("\n\n");
                    }
                    sistema.push_str(texto);
                }
                i += 1;
            }
            "tool" => {
                // La API exige alternar roles: todas las respuestas de
                // herramientas de esta vuelta van en un único mensaje user.
                let mut bloques = Vec::new();
                while i < msgs.len() && msgs[i].role == "tool" {
                    let t = &msgs[i];
                    bloques.push(AnthBlock {
                        kind: "tool_result".to_owned(),
                        tool_use_id: t.tool_call_id.clone(),
                        content: Some(Value::String(t.content.clone())),
                        ..AnthBlock::default()
                    });
                    i += 1;
                }
                // Si el mensaje anterior ya es user, los tool_result se funden
                // con él: la API exige alternancia (issue #93). Van al
                // principio del contenido, como exige la API.
                match out.last_mut() {
                    Some(ultimo) if ultimo.role == "user" => {
                        ultimo.content.splice(0..0, bloques);
                    }
                    _ => out.push(AnthMessage {
                        role: "user".to_owned(),
                        content: bloques,
                    }),
                }
            }
            "user" | "assistant" => {
                let bloques = bloques_de_mensaje(m);
                // La API exige alternar roles: dos user seguidos (un turno
                // fallido deja el user colgando) o dos assistant se funden en
                // un mensaje (issue #93).
                match out.last_mut() {
                    Some(ultimo) if ultimo.role == m.role => {
                        ultimo.content.extend(bloques);
                    }
                    _ => out.push(AnthMessage {
                        role: m.role.clone(),
                        content: bloques,
                    }),
                }
                i += 1;
            }
            _ => i += 1, // un rol que este adaptador no habla se salta
        }
    }
    // La API exige que la conversación empiece por user; tras compactar puede
    // empezar en assistant.
    if out.first().is_some_and(|m| m.role == "assistant") {
        out.insert(
            0,
            AnthMessage {
                role: "user".to_owned(),
                content: vec![AnthBlock {
                    kind: "text".to_owned(),
                    text: "(continúa la conversación)".to_owned(),
                    ..AnthBlock::default()
                }],
            },
        );
    }
    (sistema, out)
}

fn bloques_de_mensaje(m: &Message) -> Vec<AnthBlock> {
    let mut bloques = Vec::new();
    // Las imágenes van antes del texto: el modelo ve el adjunto y después lee
    // la pregunta que lo acompaña.
    for imagen in m.images.as_deref().unwrap_or_default() {
        bloques.push(AnthBlock {
            kind: "image".to_owned(),
            source: Some(AnthSource {
                kind: "base64".to_owned(),
                media_type: imagen.mime.clone(),
                data: imagen.data.clone(),
            }),
            ..AnthBlock::default()
        });
    }
    if !m.content.is_empty() {
        bloques.push(AnthBlock {
            kind: "text".to_owned(),
            text: m.content.clone(),
            ..AnthBlock::default()
        });
    }
    for llamada in m.tool_calls.as_deref().unwrap_or_default() {
        let args = if llamada.args.is_null() {
            json!({})
        } else {
            llamada.args.clone()
        };
        bloques.push(AnthBlock {
            kind: "tool_use".to_owned(),
            id: llamada.id.clone(),
            name: llamada.name.clone(),
            input: Some(args),
            ..AnthBlock::default()
        });
    }
    if bloques.is_empty() {
        // La API rechaza un mensaje sin bloques; un espacio conserva la
        // alternancia.
        bloques.push(AnthBlock {
            kind: "text".to_owned(),
            text: " ".to_owned(),
            ..AnthBlock::default()
        });
    }
    bloques
}

fn convertir_herramientas(specs: &[ToolSpec]) -> Vec<AnthTool> {
    specs
        .iter()
        .map(|spec| AnthTool {
            name: spec.name.clone(),
            description: spec.description.clone(),
            input_schema: if spec.schema.is_null() {
                json!({"type": "object", "properties": {}})
            } else {
                spec.schema.clone()
            },
        })
        .collect()
}

#[derive(Debug, Serialize)]
struct AnthRequest {
    model: String,
    max_tokens: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    system: String,
    messages: Vec<AnthMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<AnthTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<AnthChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

#[derive(Debug, Serialize)]
struct AnthMessage {
    role: String,
    content: Vec<AnthBlock>,
}

/// Bloque de contenido: texto, `tool_use` del historial, `tool_result` o
/// imagen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AnthBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    tool_use_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<AnthSource>,
}

/// Origen de una imagen: base64 dentro del mensaje, no una URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AnthSource {
    #[serde(rename = "type")]
    kind: String,
    media_type: String,
    data: String,
}

#[derive(Debug, Serialize)]
struct AnthTool {
    name: String,
    description: String,
    input_schema: Value,
}

#[derive(Debug, Serialize)]
struct AnthChoice {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Debug, Default, Deserialize)]
struct AnthRespuesta {
    #[serde(default)]
    content: Option<Vec<AnthBlock>>,
    #[serde(default)]
    stop_reason: String,
    #[serde(default)]
    usage: Option<AnthUsage>,
    #[serde(default)]
    error: Option<AnthError>,
}

#[derive(Debug, Default, Deserialize)]
struct AnthUsage {
    #[serde(default)]
    input_tokens: i64,
    #[serde(default)]
    output_tokens: i64,
}

#[derive(Debug, Default, Deserialize)]
struct AnthError {
    #[serde(default)]
    message: String,
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::extract::Request;
    use orus_core::Image;
    use serde_json::Value;

    use super::*;
    use crate::tests_soporte::{
        Contrato, cabecera, cabecera_stream, cerrar_stream, con_json, cuerpo_json, escribir_chunk,
        leer_peticion, peticion, servidor, servidor_crudo,
    };

    const RESPUESTA_SIMPLE: &str = r#"{"content":[{"type":"text","text":"hola"}],"usage":{"input_tokens":11,"output_tokens":5}}"#;
    const CLAVE: &str = "sk-ant-secreta";

    fn proveedor(base: &str) -> Anthropic {
        Anthropic::new(base, CLAVE).expect("el cliente HTTP debe armarse")
    }

    /// El mismo cliente sin espera real entre reintentos.
    fn rapido(base: &str) -> Arc<dyn Provider> {
        let mut proveedor = proveedor(base);
        proveedor.retry_delay = Some(Box::new(|_| Duration::ZERO));
        Arc::new(proveedor)
    }

    fn contrato() -> Contrato {
        Contrato {
            nombre: "anthropic",
            crear: rapido,
            respuesta_ok: RESPUESTA_SIMPLE,
            clave: CLAVE,
            marca_clave: "***",
        }
    }

    #[tokio::test]
    async fn rechaza_direcciones_inseguras() {
        crate::tests_soporte::rechaza_direccion_insegura(&contrato()).await;
    }

    #[tokio::test]
    async fn reintenta_solo_lo_pasajero() {
        crate::tests_soporte::clasifica_reintentos(&contrato()).await;
    }

    #[tokio::test]
    async fn no_sigue_redirecciones() {
        crate::tests_soporte::no_sigue_redirecciones(&contrato()).await;
    }

    #[tokio::test]
    async fn redacta_la_clave_en_errores() {
        crate::tests_soporte::redacta_la_clave(&contrato()).await;
    }

    /// En streaming el 429 llega antes de leer el cuerpo: mismo contrato y sin
    /// emitir deltas.
    #[tokio::test]
    async fn el_429_en_streaming_no_emite_deltas() {
        const CUERPO: &str =
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"espera"}}"#;
        let servidor_url = servidor(|_peticion: Request| async { con_json(429, CUERPO) }).await;
        let emitidos = Arc::new(AtomicUsize::new(0));
        let error = rapido(&servidor_url)
            .chat(ChatRequest {
                on_delta: Some(Box::new({
                    let emitidos = Arc::clone(&emitidos);
                    move |_texto: &str| {
                        emitidos.fetch_add(1, Ordering::SeqCst);
                    }
                })),
                ..peticion()
            })
            .await
            .expect_err("un 429 en streaming debe fallar");
        assert_eq!(error.status, 429);
        assert!(error.is_transient());
        assert_eq!(
            emitidos.load(Ordering::SeqCst),
            0,
            "con un 429 no debía emitirse ningún delta"
        );
    }

    #[tokio::test]
    async fn envia_cabecera_ruta_y_herramientas() {
        type Visto = (String, String, String, String, String, Value);
        let vistos = Arc::new(Mutex::new(Vec::<Visto>::new()));
        let servidor_url = servidor({
            let vistos = Arc::clone(&vistos);
            move |peticion: Request| {
                let vistos = Arc::clone(&vistos);
                async move {
                    let ruta = peticion.uri().path().to_owned();
                    let x_api_key = cabecera(peticion.headers(), "x-api-key");
                    let authorization = cabecera(peticion.headers(), "authorization");
                    let version = cabecera(peticion.headers(), "anthropic-version");
                    let content_type = cabecera(peticion.headers(), "content-type");
                    let cuerpo = cuerpo_json(peticion).await;
                    vistos.lock().expect("estado compartido").push((
                        ruta,
                        x_api_key,
                        authorization,
                        version,
                        content_type,
                        cuerpo,
                    ));
                    con_json(200, RESPUESTA_SIMPLE)
                }
            }
        })
        .await;

        let esquema = json!({"type": "object", "properties": {"ruta": {"type": "string"}}});
        let respuesta = proveedor(&servidor_url)
            .chat(ChatRequest {
                model: "modelo-x".to_owned(),
                messages: vec![
                    Message {
                        role: "system".to_owned(),
                        content: "eres concreto".to_owned(),
                        ..Message::default()
                    },
                    Message {
                        role: "user".to_owned(),
                        content: "hola".to_owned(),
                        ..Message::default()
                    },
                ],
                tools: vec![
                    ToolSpec {
                        name: "leer".to_owned(),
                        description: "lee un archivo".to_owned(),
                        schema: esquema.clone(),
                    },
                    ToolSpec {
                        name: "hora".to_owned(),
                        description: "dice la hora".to_owned(),
                        schema: Value::Null,
                    },
                ],
                on_delta: None,
                max_output_tokens: 321,
            })
            .await
            .expect("Chat debe responder");
        assert_eq!(respuesta.message.content, "hola");

        proveedor(&servidor_url)
            .chat(ChatRequest {
                max_output_tokens: 5_000,
                ..peticion()
            })
            .await
            .expect("Chat debe respetar el tope del proveedor");

        {
            let vistos = vistos.lock().expect("estado compartido");
            let (ruta, x_api_key, authorization, version, content_type, cuerpo) = &vistos[0];
            assert_eq!(ruta, "/v1/messages");
            assert_eq!(x_api_key, CLAVE);
            assert_eq!(authorization, "");
            assert_eq!(version, "2023-06-01");
            assert!(content_type.starts_with("application/json"));
            assert_eq!(cuerpo["model"], "modelo-x");
            assert_eq!(cuerpo["max_tokens"], 321);
            assert_eq!(cuerpo["system"], "eres concreto");
            assert_eq!(cuerpo["tool_choice"], json!({"type": "auto"}));
            assert!(
                cuerpo.get("stream").is_none(),
                "sin OnDelta no debe pedir stream"
            );
            let herramientas = cuerpo["tools"].as_array().expect("tools");
            assert_eq!(herramientas.len(), 2);
            assert_eq!(herramientas[0]["name"], "leer");
            assert_eq!(herramientas[0]["input_schema"], esquema);
            assert_eq!(
                herramientas[1]["input_schema"],
                json!({"type": "object", "properties": {}})
            );
            assert_eq!(
                vistos[1].5["max_tokens"], 4096,
                "el tope del proveedor limita el pedido"
            );
        }

        // Con auth Bearer se cambia `x-api-key` por `Authorization: Bearer`.
        let captura = Arc::new(Mutex::new(None::<(String, String)>));
        let servidor_url = servidor({
            let captura = Arc::clone(&captura);
            move |peticion: Request| {
                let captura = Arc::clone(&captura);
                async move {
                    let authorization = cabecera(peticion.headers(), "authorization");
                    let x_api_key = cabecera(peticion.headers(), "x-api-key");
                    *captura.lock().expect("estado compartido") = Some((authorization, x_api_key));
                    con_json(200, RESPUESTA_SIMPLE)
                }
            }
        })
        .await;
        let mut bearer = proveedor(&servidor_url);
        bearer.auth_bearer = true;
        bearer.chat(peticion()).await.expect("Chat debe responder");
        let (authorization, x_api_key) = captura
            .lock()
            .expect("estado compartido")
            .take()
            .expect("el servidor recibió el pedido");
        assert_eq!(authorization, format!("Bearer {CLAVE}"));
        assert_eq!(x_api_key, "");
    }

    #[tokio::test]
    async fn system_y_tool_results_se_traducen() {
        let cuerpo = Arc::new(Mutex::new(Value::Null));
        let servidor_url = servidor({
            let cuerpo = Arc::clone(&cuerpo);
            move |peticion: Request| {
                let cuerpo = Arc::clone(&cuerpo);
                async move {
                    *cuerpo.lock().expect("estado compartido") = cuerpo_json(peticion).await;
                    con_json(200, RESPUESTA_SIMPLE)
                }
            }
        })
        .await;
        let historial = vec![
            Message {
                role: "system".to_owned(),
                content: "eres concreto".to_owned(),
                ..Message::default()
            },
            Message {
                role: "user".to_owned(),
                content: "¿qué hay en a.txt?".to_owned(),
                ..Message::default()
            },
            Message {
                role: "assistant".to_owned(),
                content: "lo leo".to_owned(),
                tool_calls: Some(vec![ToolCall {
                    id: "toolu_1".to_owned(),
                    name: "leer".to_owned(),
                    args: json!({"ruta": "a.txt"}),
                    invalid_args: false,
                }]),
                ..Message::default()
            },
            Message {
                role: "tool".to_owned(),
                content: "contenido-del-archivo".to_owned(),
                tool_call_id: "toolu_1".to_owned(),
                ..Message::default()
            },
            Message {
                role: "tool".to_owned(),
                content: "segunda-vuelta".to_owned(),
                tool_call_id: "toolu_2".to_owned(),
                ..Message::default()
            },
            Message {
                role: "assistant".to_owned(),
                content: "listo".to_owned(),
                ..Message::default()
            },
        ];
        proveedor(&servidor_url)
            .chat(ChatRequest {
                model: "m".to_owned(),
                messages: historial,
                tools: Vec::new(),
                on_delta: None,
                max_output_tokens: 0,
            })
            .await
            .expect("Chat debe responder");

        let cuerpo = cuerpo.lock().expect("estado compartido").clone();
        let mensajes = cuerpo["messages"].as_array().expect("messages");
        // El system no viaja como mensaje; los dos tool van juntos.
        assert_eq!(mensajes.len(), 4);
        let asistente = &mensajes[1];
        assert_eq!(asistente["role"], "assistant");
        assert_eq!(asistente["content"][0]["type"], "text");
        assert_eq!(asistente["content"][1]["type"], "tool_use");
        assert_eq!(asistente["content"][1]["id"], "toolu_1");
        assert_eq!(asistente["content"][1]["name"], "leer");
        assert_eq!(asistente["content"][1]["input"], json!({"ruta": "a.txt"}));
        let herramienta = &mensajes[2];
        assert_eq!(herramienta["role"], "user");
        assert_eq!(herramienta["content"].as_array().map(Vec::len), Some(2));
        assert_eq!(herramienta["content"][0]["type"], "tool_result");
        assert_eq!(herramienta["content"][0]["tool_use_id"], "toolu_1");
        assert_eq!(
            herramienta["content"][0]["content"],
            "contenido-del-archivo"
        );
        assert_eq!(herramienta["content"][1]["tool_use_id"], "toolu_2");
        assert_eq!(mensajes[3]["role"], "assistant");
    }

    #[tokio::test]
    async fn lee_tool_use_y_usage() {
        const RESPUESTA: &str = r#"{"content":[
            {"type":"text","text":"lo reviso"},
            {"type":"tool_use","id":"toolu_1","name":"leer","input":{"ruta":"a.txt"}},
            {"type":"tool_use","id":"toolu_2","name":"hora","input":{}}],
            "usage":{"input_tokens":40,"output_tokens":7}}"#;
        let servidor_url = servidor(|_peticion: Request| async { con_json(200, RESPUESTA) }).await;

        let respuesta = proveedor(&servidor_url)
            .chat(peticion())
            .await
            .expect("Chat debe responder");

        assert_eq!(respuesta.message.content, "lo reviso");
        let llamadas = respuesta
            .message
            .tool_calls
            .as_deref()
            .expect("la respuesta trae dos llamadas");
        assert_eq!(llamadas.len(), 2);
        assert_eq!(llamadas[0].id, "toolu_1");
        assert_eq!(llamadas[0].name, "leer");
        assert_eq!(llamadas[0].args, json!({"ruta": "a.txt"}));
        assert_eq!(llamadas[1].args, json!({}));
        assert_eq!(respuesta.prompt_tokens, 40);
        assert_eq!(respuesta.completion_tokens, 7);
    }

    #[tokio::test]
    async fn muestra_el_error_del_proveedor_con_respuesta_200() {
        const RESPUESTA: &str =
            r#"{"type":"error","error":{"type":"overloaded_error","message":"sobrecargado"}}"#;
        let servidor_url = servidor(|_peticion: Request| async { con_json(200, RESPUESTA) }).await;

        let error = proveedor(&servidor_url)
            .chat(peticion())
            .await
            .expect_err("un 200 con error debe fallar");
        let mensaje = error.to_string();
        assert!(
            mensaje.contains("sobrecargado"),
            "el error no trae el mensaje del proveedor: {mensaje}"
        );
        assert!(
            !mensaje.contains("ninguna respuesta"),
            "el error no usa el mensaje del proveedor: {mensaje}"
        );
    }

    /// Un 200 sin texto ni tool_use no puede cerrar el turno en blanco: lo que
    /// no se entendió no es una respuesta (issue #93).
    #[tokio::test]
    async fn rechaza_un_200_sin_respuesta() {
        for cuerpo in [
            r#"{"content":null,"usage":{"input_tokens":0,"output_tokens":0}}"#,
            r#"{"content":[{"type":"thinking","thinking":"razonando"}],"usage":{"input_tokens":3,"output_tokens":1}}"#,
        ] {
            let servidor_url =
                servidor(move |_peticion: Request| async move { con_json(200, cuerpo) }).await;
            let error = proveedor(&servidor_url)
                .chat(peticion())
                .await
                .expect_err("un 200 sin respuesta válida debe fallar");
            assert!(
                error.to_string().contains("no devolvió ninguna respuesta"),
                "err = {error}"
            );
        }
    }

    #[tokio::test]
    async fn avisa_cuando_la_respuesta_se_corta() {
        let servidor_url = servidor(|_peticion: Request| async {
            con_json(
                200,
                r#"{"content":[{"type":"text","text":"a medias"}],"stop_reason":"max_tokens","usage":{"input_tokens":10,"output_tokens":4096}}"#,
            )
        })
        .await;

        let error = proveedor(&servidor_url)
            .chat(peticion())
            .await
            .expect_err("una respuesta cortada no es completa");
        assert_eq!(
            error.to_string(),
            "la respuesta se cortó al llegar al límite de 4096 tokens; pide una respuesta más corta o continúa en otro mensaje"
        );
        let parcial = error
            .partial
            .as_deref()
            .expect("la respuesta parcial viaja en el error");
        assert_eq!(parcial.message.content, "a medias");
    }

    /// Cubre lo que el contrato fija fuera de los doce tests de la tarjeta: imagen
    /// antes del texto, mensaje sin bloques, `input` nulo y `call_{i}`.
    #[test]
    fn normaliza_imagenes_mensajes_vacios_y_entradas_nulas() {
        let (_, mensajes) = convertir_mensajes_anthropic(&[
            Message {
                role: "user".to_owned(),
                content: "¿qué ves?".to_owned(),
                images: Some(vec![Image {
                    mime: "image/png".to_owned(),
                    data: "abc".to_owned(),
                    preview: String::new(),
                }]),
                ..Message::default()
            },
            Message {
                role: "user".to_owned(),
                ..Message::default()
            },
        ]);
        // Dos user seguidos se funden en un mensaje: la API exige alternancia
        // y un turno fallido deja un user colgando (issue #93).
        assert_eq!(mensajes.len(), 1, "dos user seguidos van en un mensaje");
        assert_eq!(mensajes[0].content[0].kind, "image");
        let source = mensajes[0].content[0].source.as_ref().expect("source");
        assert_eq!(source.media_type, "image/png");
        assert_eq!(source.data, "abc");
        assert_eq!(mensajes[0].content[1].kind, "text");
        assert_eq!(mensajes[0].content[1].text, "¿qué ves?");
        assert_eq!(mensajes[0].content[2].text, " ");

        let proveedor = proveedor("http://127.0.0.1:1");
        let respuesta = proveedor
            .leer_respuesta(
                br#"{"content":[
                    {"type":"tool_use","name":"hora","input":null},
                    {"type":"tool_use","id":"","name":"leer","input":{}}]}"#,
                4096,
            )
            .expect("la respuesta debe ser válida");
        let llamadas = respuesta.message.tool_calls.as_deref().expect("llamadas");
        assert_eq!(llamadas[0].id, "call_0");
        assert_eq!(llamadas[0].args, json!({}));
        assert_eq!(llamadas[1].id, "call_1");

        let solo_texto = proveedor
            .leer_respuesta(br#"{"content":[{"type":"text","text":"hola"}]}"#, 4096)
            .expect("la respuesta debe ser válida");
        assert_eq!(
            solo_texto.message.tool_calls, None,
            "sin tool_use, la lista de llamadas queda en None"
        );
    }

    /// La API exige alternancia: dos user seguidos (un turno fallido deja el
    /// user colgando) se funden en un mensaje, y lo mismo assistant/assistant
    /// y el user que sigue a un grupo de tool_result (issue #93). Un historial
    /// que empieza en assistant recibe el turno de cortesía delante.
    #[test]
    fn funde_roles_consecutivos() {
        let (_, mensajes) = convertir_mensajes_anthropic(&[
            Message {
                role: "user".to_owned(),
                content: "primera".to_owned(),
                ..Message::default()
            },
            Message {
                role: "user".to_owned(),
                content: "segunda".to_owned(),
                ..Message::default()
            },
            Message {
                role: "assistant".to_owned(),
                content: "respuesta".to_owned(),
                ..Message::default()
            },
            Message {
                role: "assistant".to_owned(),
                content: "sigo".to_owned(),
                ..Message::default()
            },
        ]);
        assert_eq!(
            mensajes.len(),
            2,
            "user/user y assistant/assistant se funden"
        );
        assert_eq!(mensajes[0].role, "user");
        assert_eq!(mensajes[0].content.len(), 2);
        assert_eq!(mensajes[0].content[0].text, "primera");
        assert_eq!(mensajes[0].content[1].text, "segunda");
        assert_eq!(mensajes[1].role, "assistant");
        assert_eq!(mensajes[1].content.len(), 2);
        assert_eq!(mensajes[1].content[0].text, "respuesta");
        assert_eq!(mensajes[1].content[1].text, "sigo");

        // El user que sigue a los tool_result también se funde con ellos.
        // El historial empieza en assistant: se antepone el turno de cortesía.
        let (_, mensajes) = convertir_mensajes_anthropic(&[
            Message {
                role: "assistant".to_owned(),
                tool_calls: Some(vec![ToolCall {
                    id: "toolu_1".to_owned(),
                    name: "leer".to_owned(),
                    args: json!({}),
                    invalid_args: false,
                }]),
                ..Message::default()
            },
            Message {
                role: "tool".to_owned(),
                content: "resultado".to_owned(),
                tool_call_id: "toolu_1".to_owned(),
                ..Message::default()
            },
            Message {
                role: "user".to_owned(),
                content: "gracias".to_owned(),
                ..Message::default()
            },
        ]);
        assert_eq!(mensajes.len(), 3);
        assert_eq!(mensajes[0].role, "user");
        assert_eq!(mensajes[0].content[0].text, "(continúa la conversación)");
        assert_eq!(mensajes[1].role, "assistant");
        assert_eq!(mensajes[2].role, "user");
        assert_eq!(mensajes[2].content.len(), 2);
        assert_eq!(mensajes[2].content[0].kind, "tool_result");
        assert_eq!(mensajes[2].content[1].text, "gracias");
    }

    /// El plazo de 120 s del cliente es TOTAL y corta un stream sano que dura
    /// más. En streaming el plazo debe ser por lectura (issue #93): acá el
    /// cliente de prueba lleva un plazo total de 120 ms y el stream dura
    /// 250 ms; con read_timeout el stream llega entero.
    #[tokio::test]
    async fn el_stream_no_se_corta_con_el_plazo_total() {
        let servidor_url = servidor_crudo(|mut socket| async move {
            leer_peticion(&mut socket).await;
            cabecera_stream(&mut socket).await;
            escribir_chunk(
                &mut socket,
                b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
            )
            .await;
            escribir_chunk(
                &mut socket,
                b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\"}}\n\n",
            )
            .await;
            escribir_chunk(
                &mut socket,
                b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"uno\"}}\n\n",
            )
            .await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            escribir_chunk(
                &mut socket,
                b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" dos\"}}\n\n",
            )
            .await;
            escribir_chunk(&mut socket, b"data: {\"type\":\"message_stop\"}\n\n").await;
            cerrar_stream(&mut socket).await;
        })
        .await;

        let cliente = Anthropic {
            base_url: servidor_url,
            api_key: CLAVE.to_owned(),
            client: reqwest::Client::builder()
                .timeout(Duration::from_millis(120))
                .build()
                .expect("cliente de prueba"),
            retry_delay: None,
            max_tokens: 0,
            auth_bearer: false,
        };
        let respuesta = cliente
            .chat(ChatRequest {
                on_delta: Some(Box::new(|_texto: &str| {})),
                ..peticion()
            })
            .await
            .expect("un stream sano no se corta por el plazo total");
        assert_eq!(respuesta.message.content, "uno dos");
    }
}
