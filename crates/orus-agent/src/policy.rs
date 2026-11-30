//! Política de permisos.

/// Qué puede hacer una herramienta si se corre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Risk {
    Read,
    Write,
    Exec,
}

impl Risk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Exec => "exec",
        }
    }

    /// El string del contrato. `None` es el valor desconocido que la política niega.
    pub fn parse(texto: &str) -> Option<Self> {
        match texto {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "exec" => Some(Self::Exec),
            _ => None,
        }
    }
}

/// El permiso que el usuario le da al agente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Autonomous,
    Ask,
    ReadOnly,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Autonomous => "autonomous",
            Self::Ask => "ask",
            Self::ReadOnly => "readonly",
        }
    }

    /// El string del contrato. `None` es el valor desconocido que la política niega.
    pub fn parse(texto: &str) -> Option<Self> {
        match texto {
            "autonomous" => Some(Self::Autonomous),
            "ask" => Some(Self::Ask),
            "readonly" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

/// La respuesta de la política para una llamada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Decision {
    Allow,
    AskUser,
    Deny,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AskUser => "ask_user",
            Self::Deny => "deny",
        }
    }
}

/// Dice si una llamada corre, pide confirmación o se niega.
///
/// `Mode` y `Risk` son strings
/// y un valor fuera de la lista se niega; en Rust el
/// enum no admite esos valores, así que el borde de parseo devuelve `None` y
/// `decide` lo trata como desconocido.
pub fn decide(mode: Option<Mode>, risk: Option<Risk>) -> Decision {
    let Some(risk) = risk else {
        return Decision::Deny;
    };
    let Some(mode) = mode else {
        return Decision::Deny;
    };
    match mode {
        Mode::Autonomous => match risk {
            Risk::Read | Risk::Write | Risk::Exec => Decision::Allow,
        },
        Mode::Ask => match risk {
            Risk::Read => Decision::Allow,
            Risk::Write | Risk::Exec => Decision::AskUser,
        },
        Mode::ReadOnly => match risk {
            Risk::Read => Decision::Allow,
            Risk::Write | Risk::Exec => Decision::Deny,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los 11 casos del contrato.
    #[test]
    fn decide_allow_ask_deny() {
        let casos = [
            (
                "autónomo leer",
                Some(Mode::Autonomous),
                Some(Risk::Read),
                Decision::Allow,
            ),
            (
                "autónomo escribir",
                Some(Mode::Autonomous),
                Some(Risk::Write),
                Decision::Allow,
            ),
            (
                "autónomo ejecutar",
                Some(Mode::Autonomous),
                Some(Risk::Exec),
                Decision::Allow,
            ),
            (
                "pedir leer",
                Some(Mode::Ask),
                Some(Risk::Read),
                Decision::Allow,
            ),
            (
                "pedir escribir",
                Some(Mode::Ask),
                Some(Risk::Write),
                Decision::AskUser,
            ),
            (
                "pedir ejecutar",
                Some(Mode::Ask),
                Some(Risk::Exec),
                Decision::AskUser,
            ),
            (
                "lectura leer",
                Some(Mode::ReadOnly),
                Some(Risk::Read),
                Decision::Allow,
            ),
            (
                "lectura escribir",
                Some(Mode::ReadOnly),
                Some(Risk::Write),
                Decision::Deny,
            ),
            (
                "lectura ejecutar",
                Some(Mode::ReadOnly),
                Some(Risk::Exec),
                Decision::Deny,
            ),
            ("modo vacío", None, Some(Risk::Read), Decision::Deny),
            ("riesgo vacío", Some(Mode::Autonomous), None, Decision::Deny),
        ];

        for (nombre, modo, riesgo, querido) in casos {
            assert_eq!(decide(modo, riesgo), querido, "caso: {nombre}");
        }
    }

    /// Los strings son parte del contrato y el parseo es su inverso.
    #[test]
    fn strings_del_contrato() {
        for (texto, valor) in [
            ("read", Risk::Read),
            ("write", Risk::Write),
            ("exec", Risk::Exec),
        ] {
            assert_eq!(valor.as_str(), texto);
            assert_eq!(Risk::parse(texto), Some(valor));
        }
        for (texto, valor) in [
            ("autonomous", Mode::Autonomous),
            ("ask", Mode::Ask),
            ("readonly", Mode::ReadOnly),
        ] {
            assert_eq!(valor.as_str(), texto);
            assert_eq!(Mode::parse(texto), Some(valor));
        }
        for (texto, valor) in [
            ("allow", Decision::Allow),
            ("ask_user", Decision::AskUser),
            ("deny", Decision::Deny),
        ] {
            assert_eq!(valor.as_str(), texto);
        }
        assert_eq!(Mode::parse(""), None);
        assert_eq!(Risk::parse("desconocido"), None);
    }
}
