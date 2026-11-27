use std::path::Path;

use orus_config::AllowRule;
use orus_tools::journal::{self, Journal};
use orus_tools::localtools::{self, Config};
use orus_tools::permissions;

use crate::sesion::{App, SessionError};

use crate::agent::secretos::clave_para;
use crate::agent::validacion::host_de;
use crate::agent::{AgentError, JournalEntryView};

impl App {
    /// La clave del proveedor solo si el servidor de voz vive en su mismo host
    /// Dos hosts vacíos no cuentan
    /// como coincidencia: sin destino no se manda la credencial.
    pub fn clave_de_voz(&self, destino: &str) -> Option<String> {
        let proveedor = self.settings_snapshot().agent.base_url;
        let host = host_de(destino);
        if host.is_empty() || host != host_de(&proveedor) {
            return None;
        }
        match &self.secrets {
            Some(secrets) => match clave_para(secrets.as_ref(), &proveedor) {
                Ok(Some(clave)) if !clave.is_empty() => Some(clave),
                Ok(_) | Err(_) => None,
            },
            None => None,
        }
    }

    /// Las escrituras respaldadas, de la más reciente a la más vieja
    /// Sin diario, la lista es `[]`.
    pub fn journal_entries(&self) -> Result<Vec<JournalEntryView>, SessionError> {
        let diario = Journal::open(journal::default_dir())
            .map_err(|error| SessionError::Tool(error.to_string()))?;
        let entradas = diario
            .list()
            .map_err(|error| SessionError::Tool(error.to_string()))?;
        Ok(entradas
            .into_iter()
            .map(|entrada| JournalEntryView {
                id: entrada.id,
                path: entrada.path.to_string_lossy().into_owned(),
                existed: entrada.existed,
                size: entrada.size,
                when: entrada.when,
            })
            .collect())
    }

    /// Las reglas recordadas, de la más vieja a la más nueva
    pub fn rules(&self) -> Vec<AllowRule> {
        permissions::list()
    }

    /// Quita una regla; `false` dice que no existía
    pub fn revoke_rule(&self, id: &str) -> Result<bool, SessionError> {
        permissions::revoke(id).map_err(|error| SessionError::Tool(error.to_string()))
    }

    /// Deshace las últimas `n` escrituras dentro de las carpetas permitidas
    pub fn agent_undo(&self, n: i64, force: bool) -> Result<usize, SessionError> {
        let n = n.clamp(1, 50);
        let agent = self
            .agent()
            .ok_or_else(|| SessionError::Tool("el agente no está disponible".to_owned()))?;
        // La reserva es el mismo candado que `send`: deshacer mientras el
        // agente escribe pierde una entrada del diario.
        let _reserva = match agent.reservar() {
            Ok(reserva) => reserva,
            Err(AgentError::Busy) => {
                return Err(SessionError::Ocupado(AgentError::Busy.to_string()));
            }
            Err(error) => return Err(SessionError::Tool(error.to_string())),
        };
        let cfg = self.settings_snapshot().agent;
        let mut validas: Vec<String> = Vec::new();
        for folder in cfg.folders {
            let folder = folder.trim();
            if folder.is_empty() || validas.iter().any(|vista| vista == folder) {
                continue;
            }
            if Path::new(folder).is_dir() {
                validas.push(folder.to_owned());
            }
        }
        let diario = Journal::open(journal::default_dir())
            .map_err(|error| SessionError::Tool(error.to_string()))?;
        let entradas = diario
            .list()
            .map_err(|error| SessionError::Tool(error.to_string()))?;
        if validas.is_empty() {
            return Err(SessionError::Invalido(
                "no hay carpetas permitidas configuradas que existan; no puedo deshacer con seguridad"
                    .to_owned(),
            ));
        }
        let locales = localtools::Set::new(Config {
            folders: validas,
            ..Config::default()
        })
        .map_err(|error| SessionError::Invalido(error.to_string()))?;
        if entradas.is_empty() {
            return Err(SessionError::Invalido(
                "no hay nada que deshacer".to_owned(),
            ));
        }
        let n = n.min(entradas.len() as i64);
        let guard = |ruta: &Path| {
            locales
                .check(ruta.to_string_lossy().as_ref())
                .map_err(|error| error.to_string())
        };
        let (hechas, error) = diario.undo(n, Some(&guard), force);
        match error {
            // Un deshacer parcial no se informa como si no pasara nada: las
            // ya deshechas quedan hechas y la persona tiene que saberlo (#95).
            Some(error) if hechas > 0 => Err(SessionError::Tool(format!(
                "se deshicieron {hechas} de {n} escrituras; luego falló: {error}"
            ))),
            Some(error) => Err(SessionError::Tool(error.to_string())),
            None => Ok(hechas),
        }
    }
}
