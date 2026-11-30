//! Lectura de archivos de las herramientas locales y esquemas compartidos.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use orus_agent::CancelToken;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::{Error, Set};

const MAX_LEER: usize = 1 << 20;

/// Abre un archivo para leerlo como texto. En Windows `File::open` de una
/// carpeta falla con "acceso denegado"; El contrato la abre y el llamador la rechaza.
/// Se comprueba antes para dar el mismo texto que el contrato.
fn abrir_texto(real: &Path) -> Result<File, Error> {
    if let Ok(info) = std::fs::metadata(real) {
        if info.is_dir() {
            return Err(Error::EsCarpeta);
        }
        if !info.is_file() {
            return Err(Error::Binario);
        }
    }
    Ok(File::open(real)?)
}

/// 1 MiB, sin NUL y UTF-8 válido, con.
/// los mismos textos que `read_file`.
pub(super) fn leer_texto(real: &Path) -> Result<String, Error> {
    leer_texto_abierto(abrir_texto(real)?)
}

/// Tramos comunes de la lectura de archivos.
fn leer_texto_abierto(archivo: File) -> Result<String, Error> {
    let info = archivo.metadata()?;
    if info.is_dir() {
        return Err(Error::EsCarpeta);
    }
    if info.len() > MAX_LEER as u64 {
        return Err(Error::ArchivoGrande((MAX_LEER >> 20) as u64));
    }
    let mut datos = Vec::new();
    archivo.take(MAX_LEER as u64 + 1).read_to_end(&mut datos)?;
    if datos.len() > MAX_LEER {
        return Err(Error::ArchivoGrande((MAX_LEER >> 20) as u64));
    }
    if datos.contains(&0) {
        return Err(Error::Binario);
    }
    String::from_utf8(datos).map_err(|_| Error::NoUtf8)
}

/// Esquemas compartidos entre el registro y `tools_pi`: una sola fuente para
/// que ambos no se separen (contrato T1a).
pub(super) fn esquema_lectura() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {"path": {"type": "string"}},
        "required": ["path"]
    })
}

pub(super) fn esquema_escritura() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "content": {"type": "string"}
        },
        "required": ["path", "content"]
    })
}

pub(super) fn esquema_edicion() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "old_string": {"type": "string"},
            "new_string": {"type": "string"},
            "replace_all": {"type": "boolean"}
        },
        "required": ["path", "old_string", "new_string"]
    })
}

pub(super) fn read_file_sin_cancelar(
    set: &Set,
    args: Value,
    _cancel: &CancelToken,
) -> Result<String, Error> {
    set.read_file(args)
}

/// Los argumentos llegan ya decodificados como JSON. Un `null` es el valor por defecto;
/// un tipo equivocado es "argumentos inválidos".
pub(super) fn leer_args<T: serde::de::DeserializeOwned + Default>(
    valor: Value,
) -> Result<T, Error> {
    if valor.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(valor).map_err(|_| Error::ArgumentosInvalidos)
}

/// `encoding/json` deja el cero cuando el campo vale `null`; serde no.
pub(super) fn texto_o_vacio<'de, D: Deserializer<'de>>(
    deserializador: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializador)?.unwrap_or_default())
}

#[derive(Default, Deserialize)]
struct ArgsRuta {
    #[serde(default, deserialize_with = "texto_o_vacio")]
    path: String,
}

impl Set {
    /// `abrir`: valida, abre y vuelve a validar. Si
    /// la ruta cambió entre la comprobación y la apertura, se rechaza. Es una
    /// lectura: acepta también las carpetas de solo lectura.
    fn abrir(&self, ruta: &str) -> Result<File, Error> {
        let real = self.resolve_lectura(ruta)?;
        let archivo = abrir_texto(&real)?;
        let otra = self.resolve_lectura(ruta).map_err(|_| Error::RutaCambio)?;
        if otra != real {
            return Err(Error::RutaCambio);
        }
        Ok(archivo)
    }

    /// Hasta 1 MiB, sin NUL y UTF-8.
    /// válido.
    fn read_file(&self, args: Value) -> Result<String, Error> {
        let args: ArgsRuta = leer_args(args)?;
        let archivo = self.abrir(&args.path)?;
        leer_texto_abierto(archivo)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    fn conjunto(carpeta: &Path) -> Arc<Set> {
        Arc::new(
            Set::new(super::super::Config {
                folders: vec![carpeta.to_string_lossy().into_owned()],
                ..super::super::Config::default()
            })
            .expect("Set con una carpeta temporal"),
        )
    }

    async fn correr(set: &Arc<Set>, nombre: &str, args: Value) -> Result<String, String> {
        let herramientas = set.tools_pi();
        let herramienta = herramientas
            .iter()
            .find(|herramienta| herramienta.spec().name == nombre)
            .expect("herramienta registrada");
        herramienta
            .run(args)
            .await
            .map_err(|error| error.to_string())
    }

    #[tokio::test]
    async fn read_file_reads_inside_and_rejects_dotdot() {
        let raiz = tempfile::tempdir().expect("raiz");
        let fuera = tempfile::tempdir().expect("fuera");
        std::fs::write(raiz.path().join("dentro.txt"), "hola").expect("escribir");
        std::fs::write(fuera.path().join("secreto.txt"), "no").expect("escribir");
        let set = conjunto(raiz.path());

        let dentro = raiz.path().join("dentro.txt");
        assert_eq!(
            correr(&set, "read", json!({"path": dentro.to_string_lossy()})).await,
            Ok("hola".to_owned())
        );
        let sin_ruta = correr(&set, "read", json!({"path": null}))
            .await
            .expect_err("path null es el valor cero");
        assert_eq!(sin_ruta, "falta la ruta");
        let secreto = fuera.path().join("secreto.txt");
        assert!(
            correr(&set, "read", json!({"path": secreto.to_string_lossy()}))
                .await
                .is_err()
        );
        let escape = raiz
            .path()
            .join("..")
            .join(fuera.path().file_name().expect("nombre"))
            .join("secreto.txt");
        assert!(
            correr(&set, "read", json!({"path": escape.to_string_lossy()}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn read_file_rejects_big_binary_non_utf8() {
        let raiz = tempfile::tempdir().expect("raiz");
        let grande = raiz.path().join("grande.txt");
        std::fs::write(&grande, vec![b'a'; MAX_LEER + 10]).expect("grande");
        let binario = raiz.path().join("binario.dat");
        std::fs::write(&binario, b"abc\0def").expect("binario");
        let invalido = raiz.path().join("invalido.txt");
        std::fs::write(&invalido, [0x61, 0x62, 0xff]).expect("invalido");
        let carpeta = raiz.path().join("carpeta");
        std::fs::create_dir(&carpeta).expect("carpeta");
        let set = conjunto(raiz.path());

        for (ruta, fragmento) in [
            (&grande, "más de 1 MiB"),
            (&binario, "binario"),
            (&invalido, "UTF-8"),
            (&carpeta, "es una carpeta"),
        ] {
            let error = correr(&set, "read", json!({"path": ruta.to_string_lossy()}))
                .await
                .expect_err("debía fallar");
            assert!(error.contains(fragmento), "{error} no dice {fragmento}");
        }
    }

    #[tokio::test]
    async fn read_roots_leen_pero_no_escriben_ni_deshacen() {
        let raiz = tempfile::tempdir().expect("raiz");
        let skill = tempfile::tempdir().expect("skill");
        std::fs::create_dir(skill.path().join("references")).expect("references");
        let referencia = skill.path().join("references").join("x.md");
        std::fs::write(&referencia, "de la skill").expect("x");
        let set = Arc::new(
            Set::new(super::super::Config {
                folders: vec![raiz.path().to_string_lossy().into_owned()],
                read_folders: vec![skill.path().to_string_lossy().into_owned()],
                ..super::super::Config::default()
            })
            .expect("Set con una carpeta de solo lectura"),
        );

        assert_eq!(
            correr(&set, "read", json!({"path": referencia.to_string_lossy()})).await,
            Ok("de la skill".to_owned())
        );

        let nueva = skill.path().join("references").join("y.md");
        let error = correr(
            &set,
            "write",
            json!({"path": nueva.to_string_lossy(), "content": "x"}),
        )
        .await
        .expect_err("la carpeta de la skill no se escribe");
        assert_eq!(error, "la ruta queda fuera de las carpetas permitidas");
        assert!(!nueva.exists(), "la escritura no debía llegar al disco");
        // El deshacer pregunta por `check`: la carpeta de la skill no es suya.
        assert!(matches!(
            set.check(&referencia.to_string_lossy()),
            Err(Error::Fuera)
        ));

        // `..` sigue rechazándose, incluso saliendo de una raíz de lectura.
        let escape = skill.path().join("..").join("..").join("afuera.txt");
        assert!(
            correr(&set, "read", json!({"path": escape.to_string_lossy()}))
                .await
                .is_err()
        );
    }
}
