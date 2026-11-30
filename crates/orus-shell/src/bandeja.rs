//! Bandeja del sistema: icono, menú «Abrir/Salir» y eventos del menú.
//!
//! El icono sale del mismo PNG que sirve la ventana; se reduce a 32×32 porque
//! Windows usa ese tamaño en la bandeja. Los eventos se reenvían al bucle de
//! `tao` con [`Proxy`], que es la única forma segura de despertarlo desde otro
//! hilo (`tray-icon` documenta este patrón para usuarios de tao/winit).

use std::any::Any;
use std::error::Error;
use std::fmt;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use tao::event_loop::EventLoopProxy;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Identificador del elemento que muestra la ventana.
pub const ID_ABRIR: &str = "oruscribe.abrir";
/// Identificador del elemento que termina el proceso.
pub const ID_SALIR: &str = "oruscribe.salir";
/// Texto exacto del menú del contrato.
pub const TEXTO_ABRIR: &str = "Abrir Oruscribe Agente";
/// Texto exacto del menú del contrato.
pub const TEXTO_SALIR: &str = "Salir";
/// Tooltip de la bandeja mientras no hay avisos.
pub const TOOLTIP: &str = "Oruscribe Agente";
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";

#[derive(Debug)]
pub struct PanicoIndicador(String);

impl fmt::Display for PanicoIndicador {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "la bandeja hizo panic: {}", self.0)
    }
}

impl Error for PanicoIndicador {}

fn texto_panico(panico: Box<dyn Any + Send>) -> String {
    if let Some(texto) = panico.downcast_ref::<&str>() {
        (*texto).to_owned()
    } else if let Some(texto) = panico.downcast_ref::<String>() {
        texto.clone()
    } else {
        "sin texto".to_owned()
    }
}

fn contener<T>(operacion: impl FnOnce() -> T) -> Result<T, PanicoIndicador> {
    match catch_unwind(AssertUnwindSafe(operacion)) {
        Ok(valor) => Ok(valor),
        Err(panico) => Err(PanicoIndicador(texto_panico(panico))),
    }
}

pub fn debe_reintentar(error: &(dyn Error + 'static), intento: usize) -> bool {
    error.downcast_ref::<PanicoIndicador>().is_none() && intento == 0
}

#[cfg(any(not(windows), test))]
const ESPERA_DBUS: std::time::Duration = std::time::Duration::from_millis(1000);

#[cfg(any(not(windows), test))]
const TOPE_SALIDA_DBUS: usize = 64 << 10;

#[cfg(any(not(windows), test))]
fn ejecutar_con_plazo(
    mut hijo: std::process::Child,
    plazo: std::time::Duration,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    use std::io::Read as _;

    let stdout = hijo.stdout.take()?;
    let lector = std::thread::spawn(move || {
        let mut salida = Vec::new();
        let mut limitado = stdout.take(TOPE_SALIDA_DBUS as u64);
        let _ = limitado.read_to_end(&mut salida);
        salida
    });
    let inicio = std::time::Instant::now();
    let estado = loop {
        match hijo.try_wait() {
            Ok(Some(estado)) => break estado,
            Ok(None) if inicio.elapsed() >= plazo => {
                let _ = hijo.kill();
                let _ = hijo.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => {
                let _ = hijo.kill();
                let _ = hijo.wait();
                return None;
            }
        }
    };
    let salida = lector.join().unwrap_or_default();
    Some((estado, salida))
}

#[cfg(any(not(windows), test))]
fn consultar_propiedad(argumentos: &[&str]) -> Option<String> {
    consultar_propiedad_con_plazo(argumentos, ESPERA_DBUS)
}

#[cfg(any(not(windows), test))]
fn consultar_propiedad_con_plazo(
    argumentos: &[&str],
    plazo: std::time::Duration,
) -> Option<String> {
    use std::process::Stdio;

    let (programa, resto) = argumentos.split_first()?;
    let hijo = std::process::Command::new(*programa)
        .args(resto)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (estado, salida) = ejecutar_con_plazo(hijo, plazo)?;
    if estado.success() {
        Some(String::from_utf8_lossy(&salida).into_owned())
    } else {
        None
    }
}

pub fn host_registrado(respuesta: &str) -> bool {
    respuesta
        .replace(
            |caracter: char| ['<', '>', ',', '(', ')'].contains(&caracter),
            " ",
        )
        .split_whitespace()
        .rev()
        .find_map(|token| match token {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

#[cfg(not(windows))]
static CACHE_HOST: Mutex<Option<(std::time::Instant, bool)>> = Mutex::new(None);
#[cfg(not(windows))]
const TTL_HOST: std::time::Duration = std::time::Duration::from_secs(5);

pub fn hay_host_real() -> bool {
    #[cfg(windows)]
    {
        true
    }

    #[cfg(not(windows))]
    {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return false;
        }
        if let Ok(guard) = CACHE_HOST.lock()
            && let Some((momento, registrado)) = *guard
            && momento.elapsed() < TTL_HOST
        {
            return registrado;
        }
        let destino = format!("--dest={WATCHER}");
        let interfaz = format!("string:{WATCHER}");
        let dbus_send = [
            "dbus-send",
            "--session",
            destino.as_str(),
            "--type=method_call",
            "--print-reply",
            "/StatusNotifierWatcher",
            "org.freedesktop.DBus.Properties.Get",
            interfaz.as_str(),
            "string:IsStatusNotifierHostRegistered",
        ];
        let gdbus = [
            "gdbus",
            "call",
            "--session",
            "--dest",
            WATCHER,
            "--object-path",
            "/StatusNotifierWatcher",
            "--method",
            "org.freedesktop.DBus.Properties.Get",
            WATCHER,
            "IsStatusNotifierHostRegistered",
        ];
        let registrado = [dbus_send.as_slice(), gdbus.as_slice()]
            .into_iter()
            .find_map(consultar_propiedad)
            .is_some_and(|respuesta| host_registrado(&respuesta));
        if let Ok(mut guard) = CACHE_HOST.lock() {
            *guard = Some((std::time::Instant::now(), registrado));
        }
        registrado
    }
}

pub fn calentar_host_real() {
    #[cfg(not(windows))]
    std::thread::spawn(|| {
        let _ = hay_host_real();
    });
}

/// Lectura no bloqueante pensada para el hilo principal de la ventana: si el
/// caché existe (aunque haya expirado), lo devuelve al instante y refresca en
/// segundo plano para no congelar el event loop de GTK/tao.
pub fn hay_host_real_en_ui() -> bool {
    #[cfg(windows)]
    {
        true
    }

    #[cfg(not(windows))]
    {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return false;
        }
        if let Ok(guard) = CACHE_HOST.lock()
            && let Some((momento, registrado)) = *guard
        {
            if momento.elapsed() >= TTL_HOST {
                calentar_host_real();
            }
            return registrado;
        }
        calentar_host_real();
        false
    }
}

/// Evento que despierta el bucle principal.
pub enum Aviso {
    Menu(MenuEvent),
    Bandeja(TrayIconEvent),
    Salir,
}

/// Cola compartida entre los manejadores de `tray-icon` y el bucle de `tao`.
pub type Proxy = Arc<Mutex<EventLoopProxy<Aviso>>>;

/// Mantiene vivo el icono mientras viva la app.
pub struct Bandeja {
    _icono: TrayIcon,
}

impl Bandeja {
    pub fn crear_contenida() -> Result<Self, Box<dyn Error>> {
        contener(Self::crear)?
    }

    /// Crea el icono y el menú. Sin icono no hay bandeja: el error se propaga
    /// para que `main` lo muestre en vez de arrancar a medias.
    pub fn crear() -> Result<Self, Box<dyn std::error::Error>> {
        let abrir = MenuItem::with_id(ID_ABRIR, TEXTO_ABRIR, true, None);
        let salir = MenuItem::with_id(ID_SALIR, TEXTO_SALIR, true, None);

        let menu = Menu::new();
        menu.append(&abrir)?;
        let separador = PredefinedMenuItem::separator();
        menu.append(&separador)?;
        menu.append(&salir)?;

        let icono = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(TOOLTIP)
            .with_icon(icono()?)
            .build()?;

        Ok(Self { _icono: icono })
    }
}

/// Decodifica el logo embebido y lo reduce a un cuadrado de 32×32.
fn icono() -> Result<Icon, Box<dyn std::error::Error>> {
    let bytes = include_bytes!("../../../frontend/dist/logo-512.png");
    let rgba = decodificar_rgba32(bytes, 32)?;
    Ok(Icon::from_rgba(rgba, 32, 32)?)
}

fn decodificar_rgba32(bytes: &[u8], lado: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut lector = decoder.read_info()?;
    let (ancho, alto, color) = {
        let info = lector.info();
        (info.width, info.height, info.color_type)
    };
    if ancho == 0 || alto == 0 || lado == 0 {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "el icono de la bandeja tiene dimensiones vacías",
        )));
    }
    let tamano = lector.output_buffer_size().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "el logo de la bandeja no cabe en memoria",
        )
    })?;
    let mut pixeles = vec![0u8; tamano];
    let info = lector.next_frame(&mut pixeles)?;
    let rgba = a_rgba(&pixeles[..info.buffer_size()], ancho, alto, color)?;
    Ok(reducir(&rgba, ancho, alto, lado))
}

fn a_rgba(
    crudos: &[u8],
    ancho: u32,
    alto: u32,
    color: png::ColorType,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let total_pixeles = (ancho as usize)
        .checked_mul(alto as usize)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "icono gigante"))?;
    let canales = match color {
        png::ColorType::Rgba => {
            if crudos.len() >= total_pixeles * 4 {
                return Ok(crudos[..total_pixeles * 4].to_vec());
            }
            4
        }
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        png::ColorType::Indexed => 1,
    };
    if crudos.len() < total_pixeles * canales {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "el PNG de la bandeja está truncado",
        )));
    }
    let mut salida = Vec::with_capacity(total_pixeles * 4);
    for chunk in crudos[..total_pixeles * canales].chunks_exact(canales) {
        match canales {
            3 => salida.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]),
            2 => salida.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]),
            1 => salida.extend_from_slice(&[chunk[0], chunk[0], chunk[0], 255]),
            _ => unreachable!(),
        }
    }
    Ok(salida)
}

/// Vecino más cercano: suficiente para un icono de bandeja y no arrastra una
/// dependencia de escalado.
fn reducir(origen: &[u8], ancho: u32, alto: u32, lado: u32) -> Vec<u8> {
    let mut salida = vec![0u8; (lado as usize) * (lado as usize) * 4];
    for y in 0..lado {
        for x in 0..lado {
            let origen_x = x * ancho / lado;
            let origen_y = y * alto / lado;
            let desde = ((origen_y * ancho + origen_x) as usize) * 4;
            let hasta = ((y * lado + x) as usize) * 4;
            if let Some(pixel) = origen.get(desde..desde + 4) {
                salida[hasta..hasta + 4].copy_from_slice(pixel);
            }
        }
    }
    salida
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{contener, debe_reintentar, host_registrado};

    #[test]
    fn el_panico_de_la_bandeja_se_vuelve_error() {
        let resultado =
            contener(|| -> () { std::panic::panic_any("Failed to load ayatana-appindicator3") });
        let error = resultado.expect_err("el panic no se contuvo");
        assert!(
            error.to_string().contains("ayatana-appindicator3"),
            "el mensaje del panic se perdió: {error}"
        );
        let normal: Box<dyn std::error::Error> = Box::new(std::io::Error::other("sin icono"));
        assert!(debe_reintentar(normal.as_ref(), 0));
        assert!(!debe_reintentar(normal.as_ref(), 1));
        assert!(
            !debe_reintentar(&error, 0),
            "el Lazy de libappindicator queda envenenado: reintentar no sirve"
        );
        assert_eq!(
            contener(|| 7).unwrap_or_default(),
            7,
            "una operación normal no debe cambiar"
        );
    }

    #[test]
    fn el_host_registrado_se_lee_de_la_respuesta_dbus() {
        assert!(host_registrado("   variant       boolean true\n"));
        assert!(!host_registrado("   variant       boolean false\n"));
        assert!(host_registrado("(<true>,)\n"));
        assert!(!host_registrado("(<false>,)\n"));
        assert!(!host_registrado(
            "   string \"org.kde.StatusNotifierWatcher\"\n"
        ));
        assert!(!host_registrado(""));
    }

    #[test]
    fn decodificar_png_rgb_sin_alfa_a_rgba32() {
        let mut png_rgb = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_rgb, 2, 2);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("header");
            writer
                .write_image_data(&[10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120])
                .expect("data");
        }
        let rgba = super::decodificar_rgba32(&png_rgb, 4).expect("decodifica rgb");
        assert_eq!(rgba.len(), 4 * 4 * 4);
        assert_eq!(&rgba[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn consultar_propiedad_captura_stdout_de_subproceso() {
        #[cfg(windows)]
        let args = ["cmd", "/c", "echo    variant       boolean true"];
        #[cfg(not(windows))]
        let args = ["sh", "-c", "printf '   variant       boolean true\\n'"];
        let salida = super::consultar_propiedad(&args).expect("debe capturar salida");
        assert!(
            host_registrado(&salida),
            "debió leer true de stdout, obtuvo: {salida:?}"
        );
    }

    #[test]
    fn consultar_propiedad_corta_subproceso_colgado_por_timeout() {
        // Programa directo, como en producción (`dbus-send`/`gdbus`), no un
        // shell: con `cmd /c` o `sh -c` el nieto sobrevive al kill y la prueba
        // deja un proceso colgado cinco segundos.
        #[cfg(windows)]
        let args = ["ping", "-n", "6", "127.0.0.1"];
        #[cfg(not(windows))]
        let args = ["sleep", "5"];
        let inicio = std::time::Instant::now();
        let salida =
            super::consultar_propiedad_con_plazo(&args, std::time::Duration::from_millis(80));
        assert!(salida.is_none(), "subproceso colgado debe abortarse");
        assert!(
            inicio.elapsed() < std::time::Duration::from_secs(2),
            "el corte tardó demasiado: {:?}",
            inicio.elapsed()
        );
    }
}
