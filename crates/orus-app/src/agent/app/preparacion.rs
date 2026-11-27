use std::sync::Arc;

use orus_agent::{CloudBrain, TokenFn, Tool};
use orus_harness::Toolset;

use crate::sesion::{App, SessionError};

use super::clave::clave_cacheada;
use crate::agent::secretos::clave_para;
use crate::agent::turno::AdaptadorMcp;
use crate::agent::validacion::{carpeta_de_instrucciones, pista_clave, sin_conexion, tope};
use crate::agent::vista::visibles;
use crate::agent::{AgentError, AgentView, Turno};

impl App {
    /// Arma la vista desde los ajustes, el llavero, el agente y el registro de
    /// despertar.
    pub fn agent_view(&self) -> Result<AgentView, SessionError> {
        let agent = self
            .agent()
            .ok_or_else(|| SessionError::Tool("el agente no está disponible".to_owned()))?;
        let cfg = self.settings_snapshot().agent;
        let clave = match &self.secrets {
            Some(secrets) => clave_cacheada(secrets, &cfg.base_url),
            None => Ok(None),
        };
        let (key_hint, clave_presente) = match &clave {
            Ok(Some(clave)) => (pista_clave(clave), true),
            Ok(None) | Err(_) => (String::new(), false),
        };
        let mut last_error = agent.error();
        if let Err(error) = &clave
            && last_error.is_empty()
        {
            last_error.clone_from(error);
        }
        let (tokens_in, tokens_out) = agent.tokens();
        let token = self.token_de_sesion();
        let needs_login = cfg.kind == "org"
            && (token.is_empty() || !es_jwt(&token) || self.cerebro_base().is_empty());
        Ok(AgentView {
            configured: cfg.kind == "org" || (clave_presente && !cfg.model.is_empty()),
            needs_login,
            kind: cfg.kind,
            base_url: cfg.base_url,
            model: cfg.model,
            mode: cfg.mode,
            key_hint,
            running: agent.busy(),
            messages: visibles(&agent.history_vista()),
            steps: agent.steps(),
            approvals: agent.approvals().pending(),
            draft: agent.draft(),
            conv_id: agent.conversation_id().unwrap_or_default(),
            tokens_in,
            tokens_out,
            cost_usd: agent.cost_usd(),
            folders: cfg.folders,
            programs: cfg.programs,
            wake_enabled: cfg.wake_enabled,
            wake_per_minute: tope(cfg.wake_per_minute, 3),
            wake_per_day: tope(cfg.wake_per_day, 20),
            wake_tokens_per_day: tope(cfg.wake_tokens_per_day, 20_000),
            voice_stt_url: cfg.voice_stt_url,
            voice_stt_model: cfg.voice_stt_model,
            voice_tts_url: cfg.voice_tts_url,
            voice_tts_model: cfg.voice_tts_model,
            voice_tts_voice: cfg.voice_tts_voice,
            wake_log: self
                .wake_log
                .as_ref()
                .map(|log| log.entries())
                .unwrap_or_default(),
            last_error,
        })
    }

    /// Arma el turno del envío desde los ajustes, el llavero, la sesión y el
    /// agente. El borde aporta el
    /// texto y la ruta le suma las imágenes ya normalizadas; las herramientas
    /// locales, skills y subagente los resuelve el arnés desde el `Turno`. Para
    /// `kind == "org"` el proveedor ya viaja resuelto y el arnés no construye
    /// `OpenAICompat`.
    pub async fn turno_para(&self, texto: &str) -> Result<Turno, AgentError> {
        self.turno_para_con_limite(texto, 0).await
    }

    /// Arma un turno con el presupuesto restante del despertar. Los turnos de la
    /// persona no pasan un límite; el cerebro de la organización no reporta uso
    /// de tokens y por eso no hereda este tope.
    pub async fn turno_para_con_limite(
        &self,
        texto: &str,
        max_tokens: i64,
    ) -> Result<Turno, AgentError> {
        let mut turno = self.turno_para_base(texto).await?;
        turno.max_tokens = if turno.cerebro { 0 } else { max_tokens };
        if turno.cerebro {
            self.resolver_timbre(&mut turno).await?;
        }
        self.preparar_org(turno).await
    }

    pub async fn turno_para_base(&self, texto: &str) -> Result<Turno, AgentError> {
        let cfg = self.settings_snapshot().agent;
        // Una carpeta vacía significa acceso local desactivado. El hogar nunca
        // se concede implícitamente.
        let folders = cfg.folders;
        let cwd = carpeta_de_instrucciones(&folders);
        let tiene_carpetas = !folders.is_empty();
        let modo = if cfg.mode.is_empty() {
            orus_config::DEFAULT_AGENT_MODE.to_owned()
        } else {
            cfg.mode
        };
        if cfg.kind == "org" {
            // El cerebro de la organización es `CloudBrain`: su base sale del
            // timbre y el token se lee del store en cada llamada.
            let _ = self.client().await.map_err(|error| match error {
                SessionError::LoggedOut => AgentError::Sesion(SessionError::LoggedOut),
                otro => {
                    self.report_error(
                        "agent.doorbell",
                        &format!("sin cliente de Oruscribe para armar el turno: {otro}"),
                        serde_json::json!({ "kind": "client" }),
                    );
                    sin_conexion()
                }
            })?;
            let token_de_sesion = self.token_de_sesion();
            if token_de_sesion.is_empty() {
                return Err(AgentError::Sesion(SessionError::LoggedOut));
            }
            if !es_jwt(&token_de_sesion) {
                self.report_error(
                    "agent.jwt",
                    "token de sesión sin formato JWT rechazado antes de chat-agent",
                    serde_json::Value::Null,
                );
                return Err(AgentError::Invalid(
                    "este token no sirve para el cerebro: inicia sesión con el navegador y vuelve a intentar"
                        .to_owned(),
                ));
            }
            return Ok(Turno {
                base_url: String::new(),
                modelo: cfg.model,
                modo,
                cwd,
                folders,
                cerebro: true,
                mensaje: texto.trim().to_owned(),
                imagenes: Vec::new(),
                clave: String::new(),
                proveedor: None,
                programas: cfg.programs,
                toolset: Toolset::Pi,
                max_steps: if tiene_carpetas { 40 } else { 0 },
                no_agents_md: false,
                no_skills: false,
                yes: false,
                allow_exec: false,
                es_tty: false,
                memoria: None,
                org_tools: Vec::new(),
                org_note: String::new(),
                window_tokens: cfg.window_tokens,
                max_tokens: 0,
                cost_input_per_mtok: cfg.cost_input_per_mtok,
                cost_output_per_mtok: cfg.cost_output_per_mtok,
            });
        }
        if cfg.model.is_empty() {
            return Err(AgentError::Invalid(
                "configura el agente antes de usarlo".to_owned(),
            ));
        }
        let clave = match &self.secrets {
            Some(secrets) => match clave_para(secrets.as_ref(), &cfg.base_url) {
                Ok(Some(clave)) if !clave.is_empty() => clave,
                Ok(_) => {
                    return Err(AgentError::Invalid(
                        "configura el agente antes de usarlo".to_owned(),
                    ));
                }
                // El contrato devuelve el error crudo del llavero, que el borde pinta
                // como 500; no es "falta configurar".
                Err(error) => return Err(AgentError::Turno(error)),
            },
            None => {
                return Err(AgentError::Invalid(
                    "configura el agente antes de usarlo".to_owned(),
                ));
            }
        };
        Ok(Turno {
            base_url: cfg.base_url,
            modelo: cfg.model,
            modo,
            cwd,
            folders,
            cerebro: false,
            mensaje: texto.trim().to_owned(),
            imagenes: Vec::new(),
            clave,
            proveedor: None,
            programas: cfg.programs,
            toolset: Toolset::Pi,
            max_steps: 40,
            no_agents_md: false,
            no_skills: false,
            yes: false,
            allow_exec: false,
            es_tty: false,
            memoria: None,
            org_tools: Vec::new(),
            org_note: String::new(),
            window_tokens: cfg.window_tokens,
            max_tokens: 0,
            cost_input_per_mtok: cfg.cost_input_per_mtok,
            cost_output_per_mtok: cfg.cost_output_per_mtok,
        })
    }

    async fn resolver_timbre(&self, turno: &mut Turno) -> Result<(), AgentError> {
        let client = self.client().await.map_err(|error| match error {
            SessionError::LoggedOut => AgentError::Sesion(SessionError::LoggedOut),
            otro => {
                self.report_error(
                    "agent.doorbell",
                    &format!("sin cliente de Oruscribe para el cerebro: {otro}"),
                    serde_json::json!({ "kind": "client" }),
                );
                sin_conexion()
            }
        })?;
        let timbre = client.doorbell().await.map_err(|error| {
            self.report_error(
                "agent.doorbell",
                &format!("get_my_doorbell falló: {error}"),
                serde_json::json!({ "kind": "doorbell" }),
            );
            sin_conexion()
        })?;
        let base = timbre.supabase_url.trim_end_matches('/');
        if base.is_empty() {
            self.report_error(
                "agent.doorbell",
                "el timbre no trae supabase_url",
                serde_json::json!({ "kind": "doorbell" }),
            );
            return Err(sin_conexion());
        }
        let base = format!("{base}/functions/v1");
        let app = self.clone();
        let token: TokenFn = Box::new(move || app.token_de_sesion());
        turno.proveedor = Some(Arc::new(
            CloudBrain::new(base.clone(), Some(token), self.settings_snapshot().org_slug)
                .with_workdir(turno.cwd.clone()),
        ));
        turno.base_url = base;
        Ok(())
    }

    async fn herramientas_mcp(&self) -> (Vec<Arc<dyn Tool>>, String) {
        match self.client().await {
            Ok(client) => match client.tool_specs().await {
                Ok(specs) => (
                    orus_harness::mcptools::build(
                        Some(Arc::new(AdaptadorMcp {
                            backend: client,
                            telemetria: self.telemetry(),
                        })),
                        specs,
                        &self.registro_lecturas,
                    ),
                    String::new(),
                ),
                Err(error) => {
                    self.report_error(
                        "mcp.specs",
                        &format!("no pude leer las herramientas de Oruscribe: {error}"),
                        serde_json::json!({ "kind": "specs" }),
                    );
                    (
                        Vec::new(),
                        format!("no pude leer las herramientas de Oruscribe: {error}"),
                    )
                }
            },
            Err(error) => (
                Vec::new(),
                format!(
                    "sin sesión de Oruscribe: el agente local sigue sin sus herramientas ({error})"
                ),
            ),
        }
    }

    pub async fn preparar_org(&self, mut turno: Turno) -> Result<Turno, AgentError> {
        if turno.cerebro {
            if turno.proveedor.is_none() {
                self.resolver_timbre(&mut turno).await?;
            }
            return Ok(turno);
        }
        let (org_tools, org_note) = self.herramientas_mcp().await;
        turno.org_tools = org_tools;
        turno.org_note = org_note;
        Ok(turno)
    }
}

/// Comprueba si un token tiene forma básica de JWT (`header.payload.signature`)
/// sin espacios ni caracteres de control: los tokens opacos de MCP (`syn_...`,
/// `oru_...`, etc.) funcionan en `mcp-server` pero fallan en `chat-agent` con
/// `401 UNAUTHORIZED_INVALID_JWT_FORMAT`.
pub(super) fn es_jwt(token: &str) -> bool {
    let token = token.trim();
    if token.is_empty() || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let mut partes = token.split('.');
    match (partes.next(), partes.next(), partes.next(), partes.next()) {
        (Some(a), Some(b), Some(c), None) => !a.is_empty() && !b.is_empty() && !c.is_empty(),
        _ => false,
    }
}
