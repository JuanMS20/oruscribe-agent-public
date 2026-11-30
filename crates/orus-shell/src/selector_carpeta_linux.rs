#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::process::{Command, ExitStatus, Output, Stdio};

use crate::aviso::{esta_en_path, tiene_display};

pub struct SelectorCarpeta;

const CANDIDATOS: [&str; 3] = ["zenity", "yad", "kdialog"];

pub fn disponible() -> bool {
    tiene_display() && CANDIDATOS.iter().any(|nombre| esta_en_path(nombre))
}

pub fn argumentos_con_inicio(programa: &str, home: Option<&str>) -> Vec<String> {
    let inicio = home.map(str::trim).filter(|h| !h.is_empty());
    match programa {
        "zenity" | "yad" => {
            let mut args = vec![
                "--file-selection".to_owned(),
                "--directory".to_owned(),
                "--title".to_owned(),
                "Elegir carpeta".to_owned(),
            ];
            if let Some(dir) = inicio {
                let con_barra = format!("{}/", dir.trim_end_matches('/'));
                args.push(format!("--filename={con_barra}"));
            }
            args
        }
        "kdialog" => vec![
            "--getexistingdirectory".to_owned(),
            inicio.unwrap_or(".").to_owned(),
        ],
        _ => Vec::new(),
    }
}

pub fn argumentos(programa: &str) -> Vec<String> {
    let home = std::env::var("HOME").ok();
    argumentos_con_inicio(programa, home.as_deref())
}

pub fn interpretar_salida(
    status: ExitStatus,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<Option<String>, String> {
    if status.success() {
        let ruta = String::from_utf8_lossy(stdout).trim().to_owned();
        return Ok((!ruta.is_empty()).then_some(ruta));
    }
    if status.code() == Some(1) {
        return Ok(None);
    }
    let detalle = String::from_utf8_lossy(stderr).trim().to_owned();
    if detalle.is_empty() {
        Err(format!("el selector de carpetas falló ({status})"))
    } else {
        Err(format!("el selector de carpetas falló: {detalle}"))
    }
}

fn ejecutar(programa: &str) -> Result<Output, std::io::Error> {
    Command::new(programa)
        .args(argumentos(programa))
        .stdin(Stdio::null())
        .output()
}

impl orus_api::PickFolder for SelectorCarpeta {
    fn elegir(&self) -> Result<Option<String>, String> {
        if !tiene_display() {
            return Err("no hay sesión gráfica disponible para abrir el selector".to_owned());
        }
        let Some(programa) = CANDIDATOS
            .iter()
            .copied()
            .find(|nombre| esta_en_path(nombre))
        else {
            return Err(
                "instala zenity, yad o kdialog para elegir carpetas desde la ventana".to_owned(),
            );
        };
        let salida =
            ejecutar(programa).map_err(|error| format!("no se pudo abrir {programa}: {error}"))?;
        interpretar_salida(salida.status, &salida.stdout, &salida.stderr)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{argumentos_con_inicio, interpretar_salida};

    #[cfg(unix)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code << 8)
    }

    #[cfg(windows)]
    fn exit_status(code: u32) -> std::process::ExitStatus {
        use std::os::windows::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code)
    }

    #[test]
    fn argumentos_cubren_zenity_yad_y_kdialog() {
        assert_eq!(
            argumentos_con_inicio("zenity", None),
            vec![
                "--file-selection",
                "--directory",
                "--title",
                "Elegir carpeta"
            ]
        );
        assert_eq!(
            argumentos_con_inicio("yad", Some("/home/ana")),
            vec![
                "--file-selection",
                "--directory",
                "--title",
                "Elegir carpeta",
                "--filename=/home/ana/"
            ]
        );
        assert_eq!(
            argumentos_con_inicio("kdialog", None),
            vec!["--getexistingdirectory", "."]
        );
        assert_eq!(
            argumentos_con_inicio("kdialog", Some("/home/ana")),
            vec!["--getexistingdirectory", "/home/ana"]
        );
        assert!(argumentos_con_inicio("otro", Some("/home/ana")).is_empty());
    }

    #[test]
    fn interpreta_exito_cancelacion_y_fallo() {
        assert_eq!(
            interpretar_salida(exit_status(0), b"/home/ana/proyectos\n", b""),
            Ok(Some("/home/ana/proyectos".to_owned()))
        );
        assert_eq!(interpretar_salida(exit_status(0), b"   \n", b""), Ok(None));
        assert_eq!(interpretar_salida(exit_status(1), b"", b""), Ok(None));
        let err = interpretar_salida(exit_status(2), b"", b"gtk error")
            .expect_err("código 2 debe reportar error");
        assert!(err.contains("gtk error"), "{err}");
    }
}
