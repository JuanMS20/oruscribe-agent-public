//! Arranque automático por usuario en Linux mediante XDG Autostart (`.desktop`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const ARCHIVO_DESKTOP: &str = "oruscribe-agente.desktop";

/// Ruta del `.desktop` en `$XDG_CONFIG_HOME/autostart` o `~/.config/autostart`.
pub fn archivo_autostart(config_home: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let base = config_home
        .filter(|ruta| {
            !ruta.as_os_str().is_empty()
                && (ruta.is_absolute() || ruta.to_string_lossy().starts_with('/'))
        })
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|ruta| !ruta.as_os_str().is_empty())
                .map(|casa| casa.join(".config"))
        })?;
    Some(base.join("autostart").join(ARCHIVO_DESKTOP))
}

fn archivo_sistema() -> Option<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    archivo_autostart(config_home.as_deref(), home.as_deref())
}

/// Contenido del lanzador `.desktop` para el arranque automático.
pub fn contenido_desktop(exe: &Path) -> String {
    let exec_ruta = exe
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!(
        "[Desktop Entry]\nType=Application\nName=Oruscribe Agente\nExec=\"{exec_ruta}\"\nIcon=oruscribe-agente\nX-GNOME-Autostart-enabled=true\nTerminal=false\n"
    )
}

pub fn autostart_activo_en(archivo: &Path) -> bool {
    archivo.is_file()
}

pub fn activar_autostart_en(archivo: &Path, exe: &Path) -> io::Result<()> {
    let Some(carpeta) = archivo.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ruta de autostart sin carpeta padre",
        ));
    };
    fs::create_dir_all(carpeta)?;
    fs::write(archivo, contenido_desktop(exe))
}

pub fn desactivar_autostart_en(archivo: &Path) -> io::Result<()> {
    match fs::remove_file(archivo) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn autostart_activo() -> bool {
    archivo_sistema().is_some_and(|ruta| autostart_activo_en(&ruta))
}

pub fn activar_autostart(exe: &Path) -> io::Result<()> {
    let ruta = archivo_sistema().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no hay XDG_CONFIG_HOME ni HOME para guardar el arranque automático",
        )
    })?;
    activar_autostart_en(&ruta, exe)
}

pub fn desactivar_autostart() -> io::Result<()> {
    let Some(ruta) = archivo_sistema() else {
        return Ok(());
    };
    desactivar_autostart_en(&ruta)
}

/// Ruta que lanza el `.desktop`, si se puede leer.
fn exec_de(contenido: &str) -> Option<String> {
    let linea = contenido
        .lines()
        .find_map(|linea| linea.strip_prefix("Exec="))?;
    let valor = linea.trim();
    let sin_comillas = valor
        .strip_prefix('"')
        .and_then(|resto| resto.strip_suffix('"'))
        .unwrap_or(valor);
    Some(
        sin_comillas
            .replace("\\\\", "\\")
            .replace("\\\"", "\"")
            .replace("%%", "%"),
    )
}

/// Quita el autostart solo si lo activó esta misma copia (`exe`). Así el cierre
/// de una copia portátil no borra el arranque automático de la instalación real.
pub fn desactivar_autostart_de_en(archivo: &Path, exe: &Path) -> io::Result<()> {
    let Ok(texto) = fs::read_to_string(archivo) else {
        return Ok(());
    };
    let Some(lanzado) = exec_de(&texto) else {
        return Ok(());
    };
    let mismo = fs::canonicalize(PathBuf::from(lanzado))
        .ok()
        .zip(fs::canonicalize(exe).ok())
        .is_some_and(|(a, b)| a == b);
    if mismo {
        desactivar_autostart_en(archivo)
    } else {
        Ok(())
    }
}

/// Igual que [`desactivar_autostart_de_en`], con la ruta XDG del sistema.
pub fn desactivar_autostart_de(exe: &Path) -> io::Result<()> {
    let Some(ruta) = archivo_sistema() else {
        return Ok(());
    };
    desactivar_autostart_de_en(&ruta, exe)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::path::Path;

    use super::*;

    #[test]
    fn resuelve_xdg_config_home_y_cae_a_home() {
        assert_eq!(
            archivo_autostart(Some(Path::new("/tmp/xdg")), Some(Path::new("/home/ana"))),
            Some(
                Path::new("/tmp/xdg")
                    .join("autostart")
                    .join("oruscribe-agente.desktop")
            )
        );
        assert_eq!(
            archivo_autostart(Some(Path::new("relativa")), Some(Path::new("/home/ana"))),
            Some(
                Path::new("/home/ana")
                    .join(".config")
                    .join("autostart")
                    .join("oruscribe-agente.desktop")
            )
        );
        assert_eq!(archivo_autostart(None, None), None);
    }

    #[test]
    fn activar_y_desactivar_en_carpeta_temporal() {
        let dir = tempfile::tempdir().expect("carpeta temporal");
        let desktop = dir
            .path()
            .join("autostart")
            .join("oruscribe-agente.desktop");
        let exe = dir.path().join("bin").join("oruscribe-agente");

        assert!(!autostart_activo_en(&desktop));
        activar_autostart_en(&desktop, &exe).expect("activar autostart");
        assert!(autostart_activo_en(&desktop));
        let texto = std::fs::read_to_string(&desktop).expect("leer desktop");
        assert!(texto.contains("Type=Application"));
        assert_eq!(texto, contenido_desktop(&exe));

        desactivar_autostart_en(&desktop).expect("desactivar autostart");
        assert!(!autostart_activo_en(&desktop));
        desactivar_autostart_en(&desktop).expect("desactivar repetido no falla");
    }

    #[test]
    fn desactivar_solo_si_el_autostart_apunta_a_este_ejecutable() {
        let dir = tempfile::tempdir().expect("carpeta temporal");
        let desktop = dir
            .path()
            .join("autostart")
            .join("oruscribe-agente.desktop");
        let exe = dir.path().join("bin").join("oruscribe-agente");
        let otra = dir.path().join("bin").join("otra-copia");
        std::fs::create_dir_all(exe.parent().expect("carpeta bin")).expect("carpeta bin");
        std::fs::write(&exe, b"x").expect("exe");
        std::fs::write(&otra, b"y").expect("otra");
        activar_autostart_en(&desktop, &exe).expect("activar autostart");

        // Otra copia no toca el arranque de la instalación.
        desactivar_autostart_de_en(&desktop, &otra).expect("no es suyo");
        assert!(autostart_activo_en(&desktop));

        // La copia dueña lo quita.
        desactivar_autostart_de_en(&desktop, &exe).expect("es suyo");
        assert!(!autostart_activo_en(&desktop));
    }
}
