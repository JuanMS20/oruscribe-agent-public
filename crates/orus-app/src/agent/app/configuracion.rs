use std::sync::Arc;

use orus_agent::{CloudBrain, TokenFn};
use orus_core::Message;

use crate::Secrets;
use crate::sesion::{App, SessionError};

use super::clave::invalidar_clave_cacheada;
use super::preparacion::es_jwt;
use crate::agent::secretos::{clave_para, guardar_clave_para};
use crate::agent::validacion::{
    carpetas_permitidas, host_de, programas_permitidos, texto_de_voz, validar_voz_url,
};
use crate::agent::{AgentError, AgentInput, AgentProbe, AgentView, MAX_MODELO};

impl App {
    /// Valida, guarda y devuelve la vista nueva. La reserva se toma antes de validar para que un
    /// formulario no cambie el cerebro a mitad de un turno.
    pub fn agent_configure(&self, input: AgentInput) -> Result<AgentView, AgentError> {
        let agent = self.agent().ok_or_else(|| {
            AgentError::Sesion(SessionError::Tool(
                "el agente no está disponible".to_owned(),
            ))
        })?;
        let _reserva = agent.reservar()?;

        let kind = input.kind.trim();
        let kind = if kind.is_empty() { "openai" } else { kind };
        if kind != "org" && kind != "openai" {
            return Err(AgentError::Invalid(
                "el cerebro debe ser org u openai".to_owned(),
            ));
        }
        let mut base = input.base_url.trim().to_owned();
        let modelo = input.model.trim().to_owned();
        if kind == "openai" {
            base = orus_agent::validar_base(&base)
                .map_err(|error| AgentError::Invalid(error.to_string()))?;
            if modelo.is_empty() {
                return Err(AgentError::Invalid(
                    "escribe el modelo que quieres usar".to_owned(),
                ));
            }
            if modelo.chars().count() > MAX_MODELO {
                return Err(AgentError::Invalid(format!(
                    "el modelo no puede tener más de {MAX_MODELO} caracteres"
                )));
            }
            // El modo no se recorta: " ask " no es un modo válido.
            if !matches!(input.mode.as_str(), "autonomous" | "ask" | "readonly") {
                return Err(AgentError::Invalid(
                    "el modo debe ser autonomous, ask o readonly".to_owned(),
                ));
            }
        } else if !input.mode.is_empty()
            && !matches!(input.mode.as_str(), "autonomous" | "ask" | "readonly")
        {
            return Err(AgentError::Invalid(
                "el modo debe ser autonomous, ask o readonly".to_owned(),
            ));
        }
        // Carpetas y programas permitidos se validan y guardan para ambos
        // cerebros: así `IA de Oruscribe` también puede usar el arnés Pi
        // (`read`, `write`, `edit`, `bash`) cuando se autorizan carpetas.
        let carpetas = carpetas_permitidas(&input.folders)?;
        let programas = programas_permitidos(&input.programs)?;
        // Los topes del timbre son un contrato del formulario, no del
        // proveedor: se validan siempre, también con cerebro org (#127).
        if !(0..=30).contains(&input.wake_per_minute) {
            return Err(AgentError::Invalid(
                "las ejecuciones por minuto tienen que estar entre 0 y 30 (0 = valor por defecto)"
                    .to_owned(),
            ));
        }
        if !(0..=500).contains(&input.wake_per_day) {
            return Err(AgentError::Invalid(
                "las ejecuciones por día tienen que estar entre 0 y 500 (0 = valor por defecto)"
                    .to_owned(),
            ));
        }
        if !(0..=200_000).contains(&input.wake_tokens_per_day) {
            return Err(AgentError::Invalid(
                "el presupuesto de tokens por día tiene que estar entre 0 y 200000 (0 = valor por defecto)"
                    .to_owned(),
            ));
        }
        let stt_url = validar_voz_url(&input.voice_stt_url)?;
        let tts_url = validar_voz_url(&input.voice_tts_url)?;
        let stt_model = texto_de_voz(&input.voice_stt_model, "el modelo de transcripción")?;
        let tts_model = texto_de_voz(&input.voice_tts_model, "el modelo de lectura")?;
        let tts_voice = texto_de_voz(&input.voice_tts_voice, "la voz")?;

        let clave = input.api_key.trim().to_owned();
        let mut restaurar_clave: Option<(&dyn Secrets, Option<String>)> = None;
        if kind == "openai" {
            let anterior = self.settings_snapshot().agent.base_url;
            let guardada = match &self.secrets {
                Some(secrets) => secrets.get(),
                None => Ok(None),
            };
            // Un host distinto mandaría la clave anterior a otro servidor.
            if clave.is_empty()
                && matches!(&guardada, Ok(Some(valor)) if !valor.is_empty())
                && host_de(&anterior) != host_de(&base)
            {
                return Err(AgentError::Invalid(
                    "cambiaste de proveedor: escribe también la clave de ese proveedor; la anterior no se manda a otro sitio"
                        .to_owned(),
                ));
            }
            if !clave.is_empty() {
                let Some(secrets) = &self.secrets else {
                    return Err(AgentError::Save(
                        "no hay un llavero de proveedor configurado".to_owned(),
                    ));
                };
                let previa = guardada.map_err(AgentError::Save)?;
                restaurar_clave = Some((secrets.as_ref(), previa));
                guardar_clave_para(secrets.as_ref(), &base, &clave).map_err(AgentError::Save)?;
                invalidar_clave_cacheada();
            }
        }

        let kind = kind.to_owned();
        let guardado = orus_config::editar(move |settings| {
            settings.agent.kind.clone_from(&kind);
            settings.agent.voice_stt_url = stt_url;
            settings.agent.voice_stt_model = stt_model;
            settings.agent.voice_tts_url = tts_url;
            settings.agent.voice_tts_model = tts_model;
            settings.agent.voice_tts_voice = tts_voice;
            if kind == "openai" {
                settings.agent.base_url = base;
                settings.agent.model = modelo;
                settings.agent.mode = input.mode;
                settings.agent.mode_explicit = true;
                settings.agent.folders = carpetas;
                settings.agent.programs = programas;
            } else {
                // Una llamada parcial con solo `kind: "org"` (sin `mode`)
                // conserva carpetas/programas ya guardados del arnés; si llega
                // el formulario completo (`mode` presente) o listas explícitas,
                // se aplican para el arnés Pi.
                let formulario_completo = !input.mode.is_empty();
                if formulario_completo {
                    settings.agent.mode = input.mode;
                    settings.agent.mode_explicit = true;
                    settings.agent.folders = carpetas;
                    settings.agent.programs = programas;
                } else {
                    if !carpetas.is_empty() {
                        settings.agent.folders = carpetas;
                    }
                    if !programas.is_empty() {
                        settings.agent.programs = programas;
                    }
                }
            }
            settings.agent.wake_enabled = input.wake_enabled;
            settings.agent.wake_per_minute = input.wake_per_minute;
            settings.agent.wake_per_day = input.wake_per_day;
            settings.agent.wake_tokens_per_day = input.wake_tokens_per_day;
        });
        if let Err(error) = guardado {
            if let Some((secrets, anterior)) = restaurar_clave {
                let resultado = match &anterior {
                    Some(valor) => secrets.set(valor),
                    None => secrets.delete(),
                };
                invalidar_clave_cacheada();
                if let Err(fallo) = resultado {
                    let _ = secrets.delete();
                    invalidar_clave_cacheada();
                    return Err(AgentError::Save(format!(
                        "{error}; no se pudo restaurar la clave anterior: {fallo}"
                    )));
                }
            }
            return Err(AgentError::Save(error.to_string()));
        }
        // Se relee el disco para que la memoria quede igual a lo guardado.
        self.replace_settings(orus_config::load());
        self.agent_view().map_err(AgentError::Sesion)
    }

    /// Prueba el proveedor del formulario sin guardar nada. Todos los caminos son 200 salvo la validación.
    pub async fn agent_test(&self, input: AgentInput) -> Result<AgentProbe, AgentError> {
        let kind = input.kind.trim();
        let kind = if kind.is_empty() { "openai" } else { kind };
        if kind != "org" && kind != "openai" {
            return Err(AgentError::Invalid(
                "el cerebro debe ser org u openai".to_owned(),
            ));
        }
        // El mismo rechazo que `turno_para` (:420-425): un token syn_ es del
        // MCP, no del cerebro, y la prueba no debe mandarlo como Bearer.
        if kind == "org" {
            // Sin base no hay a dónde ir. Con base y sin token, el corte lo
            // pone el cerebro (`CloudBrain::chat`): su mensaje de sesión es el
            // que la persona necesita, no el de "espera a estar en línea".
            if self.cerebro_base().is_empty() {
                return Ok(AgentProbe {
                    error: "aún no hay conexión con Oruscribe: espera a estar en línea".to_owned(),
                    ..AgentProbe::default()
                });
            }
            let token_actual = self.token_de_sesion();
            if !token_actual.is_empty() && !es_jwt(&token_actual) {
                return Ok(AgentProbe {
                    error: "este token no sirve para el cerebro: inicia sesión con el navegador y vuelve a intentar".to_owned(),
                    ..AgentProbe::default()
                });
            }
        }
        let agent = self.agent().ok_or_else(|| {
            AgentError::Sesion(SessionError::Tool(
                "el agente no está disponible".to_owned(),
            ))
        })?;
        // Probar no reserva: la configuración no cuenta, solo una ejecución viva
        if agent.busy() {
            return Ok(AgentProbe {
                error: "espera a que termine la ejecución en curso y vuelve a probar".to_owned(),
                ..AgentProbe::default()
            });
        }

        let guardado = self.settings_snapshot().agent;
        let modelo = {
            let modelo = input.model.trim();
            if modelo.is_empty() {
                guardado.model.clone()
            } else {
                modelo.to_owned()
            }
        };
        let proveedor: Arc<dyn orus_agent::Provider> = if kind == "org" {
            let base = self.cerebro_base();
            if base.is_empty() {
                return Ok(AgentProbe {
                    error: "aún no hay conexión con Oruscribe: espera a estar en línea".to_owned(),
                    ..AgentProbe::default()
                });
            }
            // El token se lee en cada llamada: es de la sesión, no del cerebro.
            let app = self.clone();
            let token: TokenFn = Box::new(move || app.token_de_sesion());
            Arc::new(CloudBrain::new(
                base,
                Some(token),
                self.settings_snapshot().org_slug,
            ))
        } else {
            let base = {
                let base = input.base_url.trim();
                if base.is_empty() {
                    guardado.base_url.clone()
                } else {
                    base.to_owned()
                }
            };
            if base.is_empty() {
                return Err(AgentError::Invalid(
                    "escribe la dirección del proveedor".to_owned(),
                ));
            }
            let limpia = orus_agent::validar_base(&base)
                .map_err(|error| AgentError::Invalid(error.to_string()))?;
            if modelo.is_empty() {
                return Err(AgentError::Invalid(
                    "escribe el modelo que quieres usar".to_owned(),
                ));
            }
            if modelo.chars().count() > MAX_MODELO {
                return Err(AgentError::Invalid(format!(
                    "el modelo no puede tener más de {MAX_MODELO} caracteres"
                )));
            }
            let clave = {
                let clave = input.api_key.trim();
                if clave.is_empty() {
                    match &self.secrets {
                        Some(secrets) => match clave_para(secrets.as_ref(), &guardado.base_url) {
                            Ok(Some(clave_guardada)) => {
                                // Un host distinto mandaría la clave anterior a
                                // otro servidor.
                                if host_de(&guardado.base_url) != host_de(&limpia) {
                                    return Err(AgentError::Invalid(
                                        "cambiaste de proveedor: escribe también la clave de ese proveedor"
                                            .to_owned(),
                                    ));
                                }
                                clave_guardada
                            }
                            Ok(None) | Err(_) => {
                                return Err(AgentError::Invalid(
                                    "configura el agente antes de usarlo".to_owned(),
                                ));
                            }
                        },
                        None => {
                            return Err(AgentError::Invalid(
                                "configura el agente antes de usarlo".to_owned(),
                            ));
                        }
                    }
                } else {
                    clave.to_owned()
                }
            };
            let construido = match &self.proveedor {
                Some(fabrica) => fabrica(&limpia, &clave),
                None => orus_agent::nuevo_proveedor_por_url(&limpia, &clave, None)
                    .map(|proveedor| Arc::new(proveedor) as Arc<dyn orus_agent::Provider>),
            };
            match construido {
                Ok(proveedor) => proveedor,
                // La misma razón que vería la persona al guardar.
                Err(error) => {
                    return Ok(AgentProbe {
                        error: error.to_string(),
                        ..AgentProbe::default()
                    });
                }
            }
        };

        let peticion = orus_agent::ChatRequest {
            model: modelo,
            messages: vec![Message {
                role: "user".to_owned(),
                content: "Responde solo: ok".to_owned(),
                ..Message::default()
            }],
            tools: Vec::new(),
            on_delta: None,
            max_output_tokens: 0,
        };
        let inicio = std::time::Instant::now();
        let respuesta =
            tokio::time::timeout(std::time::Duration::from_secs(20), proveedor.chat(peticion))
                .await;
        let ms = i64::try_from(inicio.elapsed().as_millis()).unwrap_or(i64::MAX);
        let respuesta = match respuesta {
            Ok(Ok(respuesta)) => respuesta,
            Ok(Err(error)) => {
                return Ok(AgentProbe {
                    ms,
                    error: error.to_string(),
                    ..AgentProbe::default()
                });
            }
            Err(_) => {
                return Ok(AgentProbe {
                    ms,
                    error: "el proveedor no respondió en 20 segundos".to_owned(),
                    ..AgentProbe::default()
                });
            }
        };
        let mut texto = respuesta.message.content.trim().to_owned();
        if texto.is_empty() {
            texto = "(respuesta vacía)".to_owned();
        }
        if texto.chars().count() > 160 {
            texto = texto.chars().take(160).collect();
        }
        Ok(AgentProbe {
            ok: true,
            ms,
            reply: texto,
            error: String::new(),
        })
    }
}
