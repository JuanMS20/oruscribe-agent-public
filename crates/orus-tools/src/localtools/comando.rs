//! Un programa permitido, sin shell, con argumentos sueltos,
//! entorno limpio, tope de salida y timeout que mata el árbol.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orus_agent::CancelToken;

#[cfg(windows)]
use std::mem::size_of;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
};
#[cfg(windows)]
use windows_sys::core::BOOL;

use super::proceso::{attach_tree, kill_tree, prepare_process};
use super::{Error, Set};

pub(super) fn comprobar_lista(set: &Set, programa: &str, cwd: &Path) -> Result<(), Error> {
    let programa = programa.trim();
    if programa.is_empty() {
        return Err(Error::FaltaPrograma);
    }
    if programa.contains(['/', '\\']) {
        let real = super::canon::canon(&cwd.join(programa)).map_err(Error::ProgramaNoExiste)?;
        let real_texto = super::clave_programa(&real.to_string_lossy());
        if set
            .rutas_prog
            .iter()
            .any(|permitida| permitida == &real_texto)
        {
            return Ok(());
        }
        return Err(Error::ProgramaNoPermitido);
    }
    if set.nombres.contains(&super::clave_programa(programa)) {
        return Ok(());
    }
    Err(Error::ProgramaNoPermitido)
}

/// Tope de salida.
const MAX_SALIDA: usize = 64 << 10;

/// El cuerpo común de las herramientas: arranca un `Command` ya configurado
/// con árbol de procesos, tope de salida, timeout y cancelación.
/// `tras_spawn` corre entre el arranque y la asignación al árbol; las pruebas
/// lo usan para simular un nieto creado en esa ventana.
pub(super) fn ejecutar(
    cmd: &mut Command,
    timeout: Duration,
    cancel: &CancelToken,
    tras_spawn: impl FnOnce(),
) -> Result<String, Error> {
    ejecutar_con_arbol(cmd, timeout, cancel, tras_spawn, attach_tree)
}

fn ejecutar_con_arbol(
    cmd: &mut Command,
    timeout: Duration,
    cancel: &CancelToken,
    tras_spawn: impl FnOnce(),
    attach: fn(u32) -> Option<super::proceso::Arbol>,
) -> Result<String, Error> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_SUSPENDED);
    }
    prepare_process(cmd);
    let mut hijo = cmd.spawn().map_err(Error::Ejecutar)?;
    tras_spawn();
    let arbol = attach(hijo.id());
    #[cfg(windows)]
    if arbol.is_none() {
        let _ = hijo.kill();
        let _ = hijo.wait();
        return Err(Error::Ejecutar(std::io::Error::other(
            "no se pudo asignar el proceso al árbol; el hijo se mató antes de reanudarlo",
        )));
    }
    #[cfg(windows)]
    if !reanudar_hijo(hijo.id()) {
        // Sin reanudación el proceso quedaría suspendido para siempre: se
        // mata y se reporta, en vez de colgar la herramienta hasta el plazo.
        let _ = hijo.kill();
        let _ = hijo.wait();
        cerrar(Vec::new(), arbol, hijo.id());
        return Err(Error::Ejecutar(std::io::Error::other(
            "no se pudo reanudar el proceso creado suspendido",
        )));
    }

    let acumulada = Arc::new(Mutex::new(Limitado::nuevo(MAX_SALIDA)));
    let mut lectores = Vec::new();
    if let Some(salida) = hijo.stdout.take() {
        lectores.push(drenar(salida, Arc::clone(&acumulada)));
    }
    if let Some(error) = hijo.stderr.take() {
        lectores.push(drenar(error, Arc::clone(&acumulada)));
    }

    let inicio = Instant::now();
    let estado = loop {
        match hijo.try_wait() {
            Ok(Some(estado)) => break estado,
            Ok(None) => {}
            Err(error) => {
                let _ = hijo.kill();
                let _ = hijo.wait();
                cerrar(lectores, arbol, hijo.id());
                return Err(Error::ComandoFallo {
                    error: error.to_string(),
                    salida: texto(&acumulada),
                });
            }
        }
        if cancel.esta_cancelado() {
            kill_tree(arbol.as_ref(), hijo.id());
            let _ = hijo.wait();
            cerrar(lectores, arbol, hijo.id());
            return Err(Error::Cancelado);
        }
        if inicio.elapsed() >= timeout {
            kill_tree(arbol.as_ref(), hijo.id());
            let _ = hijo.wait();
            cerrar(lectores, arbol, hijo.id());
            return Err(Error::ComandoTimeout {
                duracion: duracion_texto(timeout),
                salida: texto(&acumulada),
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    cerrar(lectores, arbol, hijo.id());
    let salida = texto(&acumulada);
    if !estado.success() {
        return Err(Error::ComandoFallo {
            error: estado_texto(estado),
            salida,
        });
    }
    Ok(salida)
}

/// Cierra el árbol **antes** de juntar a los lectores. Si el comando dejó un
/// nieto vivo con la tubería heredada, el lector no recibe EOF y `join` no
/// vuelve nunca: el plazo del bucle ya no lo cubre (issue #55). Al cerrar el
/// Job Object (`KILL_ON_JOB_CLOSE`) o matar el grupo, el nieto muere, la
/// tubería se cierra y los lectores terminan.
fn cerrar(
    lectores: Vec<std::thread::JoinHandle<()>>,
    arbol: Option<super::proceso::Arbol>,
    pid: u32,
) {
    match arbol {
        Some(arbol) => arbol.close(),
        // Sin Job Object (o en Unix, donde el árbol es el grupo de procesos)
        // queda matar por el id, como en el camino del timeout.
        None => kill_tree(None, pid),
    }
    for lector in lectores {
        let _ = lector.join();
    }
}

/// Copia de la salida ya juntada por los dos lectores.
fn texto(acumulada: &Arc<Mutex<Limitado>>) -> String {
    match acumulada.lock() {
        Ok(limitado) => limitado.texto(),
        Err(_) => String::new(),
    }
}

/// ToolHelp vive en la feature `Win32_System_Diagnostics_ToolHelp`, que este
/// crate no habilita, y `Cargo.toml` lo trabaja otro lote: las tres funciones
/// se declaran acá contra kernel32, que windows-sys ya enlaza. Si la feature
/// se habilita, estas declaraciones se borran y se usan las de windows-sys.
#[cfg(windows)]
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;

#[cfg(windows)]
#[repr(C)]
struct THREADENTRY32 {
    dw_size: u32,
    cnt_usage: u32,
    th32_thread_id: u32,
    th32_owner_process_id: u32,
    tp_base_pri: i32,
    tp_delta_pri: i32,
    dw_flags: u32,
}

#[cfg(windows)]
#[allow(non_snake_case)]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(dwFlags: u32, th32ProcessID: u32) -> HANDLE;
    fn Thread32First(hSnapshot: HANDLE, lpte: *mut THREADENTRY32) -> BOOL;
    fn Thread32Next(hSnapshot: HANDLE, lpte: *mut THREADENTRY32) -> BOOL;
}

/// Reanuda los hilos del proceso creado suspendido, recién asignado al Job
/// Object. Un proceso creado con `CREATE_SUSPENDED` tiene un solo hilo; se
/// busca por el pid del dueño en el snapshot de hilos del sistema. Devuelve
/// si al menos un hilo se reanudó.
#[cfg(windows)]
fn reanudar_hijo(pid: u32) -> bool {
    // SAFETY: el snapshot es un handle propio que se cierra al final;
    // Thread32First/Next escriben en `entrada`, que vive durante la llamada
    // y lleva dw_size con el tamaño exacto de la estructura.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entrada = THREADENTRY32 {
            dw_size: size_of::<THREADENTRY32>() as u32,
            cnt_usage: 0,
            th32_thread_id: 0,
            th32_owner_process_id: 0,
            tp_base_pri: 0,
            tp_delta_pri: 0,
            dw_flags: 0,
        };
        let mut reanudado = false;
        let mut hay = Thread32First(snapshot, &mut entrada);
        while hay != 0 {
            if entrada.th32_owner_process_id == pid {
                // SAFETY: OpenThread devuelve un handle propio o NULL;
                // ResumeThread recibe ese handle y se cierra después.
                let hilo = OpenThread(THREAD_SUSPEND_RESUME, 0, entrada.th32_thread_id);
                if !hilo.is_null() {
                    if ResumeThread(hilo) != u32::MAX {
                        reanudado = true;
                    }
                    CloseHandle(hilo);
                }
            }
            hay = Thread32Next(snapshot, &mut entrada);
        }
        CloseHandle(snapshot);
        reanudado
    }
}

/// `cmd.Env` del contrato es una lista de "NOMBRE=valor"; `Command` de Rust pide
/// pares. Se parte por el primer `=`, igual que el entorno del sistema.
pub(super) fn aplicar_entorno(cmd: &mut Command, entorno: &[String]) {
    for variable in entorno {
        if let Some((nombre, valor)) = variable.split_once('=') {
            cmd.env(nombre, valor);
        }
    }
}

/// `exec.LookPath`: recorre el PATH de la app (el del sistema), no el entorno
/// limpio que recibe el hijo. Solo lo usa el descubrimiento de Git Bash.
#[cfg(windows)]
pub(super) fn buscar_en_path(nombre: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|carpeta| probar_en(&carpeta, nombre))
}

#[cfg(windows)]
fn probar_en(carpeta: &Path, nombre: &str) -> Option<PathBuf> {
    let directo = carpeta.join(nombre);
    if directo.is_file() {
        return Some(directo);
    }
    if Path::new(nombre).extension().is_some() {
        return None;
    }
    let extensiones = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    for extension in extensiones
        .split(';')
        .filter(|extension| !extension.is_empty())
    {
        let candidato = carpeta.join(format!("{nombre}{extension}"));
        if candidato.is_file() {
            return Some(candidato);
        }
    }
    None
}

pub(super) fn reenviar_variables(
    entorno: &mut Vec<String>,
    nombres: &[&str],
    valor: impl Fn(&str) -> Option<String>,
) {
    for nombre in nombres {
        if let Some(valor) = valor(nombre)
            && !valor.is_empty()
            && !valor.contains(['\0', '\n', '\r'])
        {
            entorno.push(format!("{nombre}={valor}"));
        }
    }
}

/// Cada comando tiene su propio HOME.
/// porque `/tmp` lo puede escribir cualquiera del equipo. En Windows solo la
/// usan las pruebas, como la tabla de variables del contrato.
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) fn entorno_unix(home: &str) -> Vec<String> {
    vec![
        "PATH=/usr/local/bin:/usr/bin:/bin".to_owned(),
        format!("HOME={home}"),
        "LANG=C.UTF-8".to_owned(),
    ]
}

/// Solo lo mínimo para que un programa.
/// normal arranque. En Unix solo la usan las pruebas.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn entorno_windows(system: &str, temp: &str) -> Vec<String> {
    vec![
        format!("SystemRoot={system}"),
        format!("WINDIR={system}"),
        format!("PATH={system}\\System32;{system}"),
        "PATHEXT=.COM;.EXE;.BAT;.CMD".to_owned(),
        format!("TEMP={temp}"),
        format!("TMP={temp}"),
    ]
}

/// Carpeta temporal de escritura del comando; se borra al salir. Es el HOME
/// temporal de `bash` y `run_command`: el perfil real no se copia acá, solo se
/// reenvían rutas puntuales de configuración.
pub(super) struct HomeTemporal {
    pub(super) ruta: PathBuf,
}

impl HomeTemporal {
    pub(super) fn crear() -> Result<Self, Error> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for intento in 0..100 {
            let ruta = base.join(format!("oruscribe-home-{pid}-{intento}"));
            match std::fs::create_dir(&ruta) {
                Ok(()) => return Ok(Self { ruta }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(Error::PrepararEntorno(error)),
            }
        }
        Err(Error::PrepararEntorno(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "no se pudo crear una carpeta HOME temporal",
        )))
    }
}

impl Drop for HomeTemporal {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.ruta);
    }
}

/// Guarda hasta `max` bytes sin bloquear al proceso que escribe
/// Si se pasa, conserva el inicio y el final y marca el
/// hueco: el error de un `cargo build` o un `pytest` está en la cola.
struct Limitado {
    max: usize,
    cabeza: Vec<u8>,
    cola: std::collections::VecDeque<u8>,
    cortado: bool,
}

const CABEZA_SALIDA: usize = 8 << 10;

impl Limitado {
    fn nuevo(max: usize) -> Self {
        Self {
            max,
            cabeza: Vec::new(),
            cola: std::collections::VecDeque::new(),
            cortado: false,
        }
    }

    fn escribir(&mut self, datos: &[u8]) {
        let tope_cabeza = CABEZA_SALIDA.min(self.max);
        let para_cabeza = tope_cabeza
            .saturating_sub(self.cabeza.len())
            .min(datos.len());
        self.cabeza.extend_from_slice(&datos[..para_cabeza]);
        self.cola.extend(&datos[para_cabeza..]);
        let tope_cola = self.max - tope_cabeza;
        if self.cola.len() > tope_cola {
            let sobra = self.cola.len() - tope_cola;
            self.cola.drain(..sobra);
            self.cortado = true;
        }
    }

    fn texto(&self) -> String {
        let mut salida = String::from_utf8_lossy(&self.cabeza).into_owned();
        if self.cortado {
            salida.push_str("\n[recortado]\n");
        }
        let cola: Vec<u8> = self.cola.iter().copied().collect();
        salida.push_str(&String::from_utf8_lossy(&cola));
        salida
    }
}

/// Un hilo por tubería; los dos escriben en el mismo colector
fn drenar<R: Read + Send + 'static>(
    mut origen: R,
    acumulada: Arc<Mutex<Limitado>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        loop {
            match origen.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(mut limitado) = acumulada.lock() {
                        limitado.escribir(&buffer[..n]);
                    }
                }
                Err(_) => break,
            }
        }
    })
}

/// `time.Duration.String` del contrato: "1m0s" para 60 s, "300ms" para 300 ms.
fn duracion_texto(duracion: Duration) -> String {
    let nanos = duracion.as_nanos();
    if nanos < 1_000 {
        return format!("{nanos}ns");
    }
    if nanos < 1_000_000 {
        return format!("{}{}µs", nanos / 1_000, fraccion((nanos % 1_000) as u64, 3));
    }
    if nanos < 1_000_000_000 {
        return format!(
            "{}{}ms",
            nanos / 1_000_000,
            fraccion((nanos % 1_000_000) as u64, 6)
        );
    }
    let segundos = nanos / 1_000_000_000;
    let resto = fraccion((nanos % 1_000_000_000) as u64, 9);
    let seg = segundos % 60;
    let min = (segundos / 60) % 60;
    let horas = segundos / 3600;
    if horas > 0 {
        format!("{horas}h{min}m{seg}{resto}s")
    } else if min > 0 {
        format!("{min}m{seg}{resto}s")
    } else {
        format!("{seg}{resto}s")
    }
}

/// Parte fraccionaria de un `Duration` con los ceros de la derecha quitados.
fn fraccion(resto: u64, ancho: usize) -> String {
    if resto == 0 {
        return String::new();
    }
    let mut texto = format!("{resto:0ancho$}");
    while texto.ends_with('0') {
        texto.pop();
    }
    format!(".{texto}")
}

/// Texto del error de `cmd.Wait`: el contrato imprime "exit status N" o
/// "signal: killed".
fn estado_texto(estado: ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(senal) = estado.signal() {
            let nombre = match senal {
                libc::SIGKILL => "killed",
                libc::SIGTERM => "terminated",
                libc::SIGINT => "interrupt",
                _ => return format!("signal: {senal}"),
            };
            return format!("signal: {nombre}");
        }
    }
    match estado.code() {
        Some(codigo) => format!("exit status {codigo}"),
        None => "exit status desconocido".to_owned(),
    }
}

/// Nombre del test que hace de programa externo; lo comparten los tests de
/// `proceso.rs`.
#[cfg(test)]
pub(super) const NOMBRE_AYUDANTE: &str = "localtools::comando::tests::ayudante_proceso";

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::io::Write;
    #[cfg(windows)]
    use std::process::Stdio;
    use std::time::Duration;
    #[cfg(windows)]
    use std::time::Instant;

    use super::*;

    #[cfg(windows)]
    fn args_ayudante(modo: &str, extra: &[String]) -> Vec<String> {
        let mut args = vec![
            "--exact".to_owned(),
            NOMBRE_AYUDANTE.to_owned(),
            "--nocapture".to_owned(),
            "--".to_owned(),
            format!("mode={modo}"),
        ];
        args.extend(extra.iter().cloned());
        args
    }

    #[test]
    fn ejecucion_no_plega_mayusculas_y_no_reanuda_sin_arbol() {
        #[cfg(not(windows))]
        {
            let base = tempfile::tempdir().expect("carpeta temporal");
            let permitido = base.path().join("tool");
            let distinto = base.path().join("TOOL");
            std::fs::write(&permitido, b"x").expect("tool");
            std::fs::write(&distinto, b"y").expect("TOOL");
            let set = Set::new(crate::localtools::Config {
                programs: vec![permitido.to_string_lossy().into_owned()],
                ..crate::localtools::Config {
                    folders: vec![base.path().to_string_lossy().into_owned()],
                    ..crate::localtools::Config::default()
                }
            })
            .expect("Set con la ruta permitida");
            assert!(
                super::super::comando::comprobar_lista(
                    &set,
                    &permitido.to_string_lossy(),
                    base.path()
                )
                .is_ok()
            );
            assert!(
                super::super::comando::comprobar_lista(
                    &set,
                    &distinto.to_string_lossy(),
                    base.path()
                )
                .is_err(),
                "TOOL es otro ejecutable en un sistema sensible a mayúsculas"
            );
        }
        #[cfg(windows)]
        {
            let exe = std::env::current_exe().expect("exe de pruebas");
            let mut cmd = Command::new(exe);
            cmd.args(args_ayudante("echo", &[format!("arg={}", "hola")]));
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .env_clear();
            let inicio = Instant::now();
            let error = ejecutar_con_arbol(
                &mut cmd,
                Duration::from_secs(30),
                &CancelToken::new(),
                || {},
                |_| None,
            )
            .expect_err("sin Job Object el hijo suspendido se mata y se reporta");
            assert!(error.to_string().contains("árbol"), "{error}");
            assert!(
                inicio.elapsed() < Duration::from_secs(5),
                "tardó {:?} en fallar",
                inicio.elapsed()
            );
        }
    }

    #[test]
    fn env_unix_only_home_lang_path() {
        let entorno = entorno_unix("/x/h");
        assert!(entorno.contains(&"HOME=/x/h".to_owned()));
        assert_eq!(nombres_de_variables(&entorno), ["HOME", "LANG", "PATH"]);
    }

    #[test]
    fn env_windows_only_expected_vars() {
        let entorno = entorno_windows(r"C:\Windows", r"C:\Temp");
        assert_eq!(
            nombres_de_variables(&entorno),
            ["PATH", "PATHEXT", "SystemRoot", "TEMP", "TMP", "WINDIR"]
        );
    }

    fn nombres_de_variables(entorno: &[String]) -> Vec<String> {
        let mut nombres: Vec<String> = entorno
            .iter()
            .map(|variable| {
                variable
                    .split_once('=')
                    .map(|(nombre, _)| nombre.to_owned())
                    .unwrap_or_default()
            })
            .collect();
        nombres.sort();
        nombres
    }

    /// Programa externo de los tests. Solo actúa cuando recibe `--` y un
    /// `mode=`, como.
    #[test]
    fn ayudante_proceso() {
        let argumentos: Vec<String> = std::env::args().collect();
        let Some(corte) = argumentos.iter().position(|argumento| argumento == "--") else {
            return;
        };
        let mut modo = String::new();
        let mut marca = String::new();
        let mut texto = String::new();
        for argumento in &argumentos[corte + 1..] {
            if let Some(valor) = argumento.strip_prefix("mode=") {
                modo = valor.to_owned();
            } else if let Some(valor) = argumento.strip_prefix("marker=") {
                marca = valor.to_owned();
            } else if let Some(valor) = argumento.strip_prefix("arg=") {
                texto = valor.to_owned();
            }
        }
        match modo.as_str() {
            "env" => {
                print!(
                    "SECRETO={}",
                    std::env::var("ORUSCRIBE_TEST_SECRET").unwrap_or_default()
                );
            }
            "echo" => print!("ARG={texto}"),
            "grande" => print!("{}FIN-DEL-ERROR", "a".repeat(70 * 1024)),
            "family" => {
                let mut hijo = Command::new(std::env::current_exe().expect("exe de pruebas"))
                    .args([
                        "--exact",
                        NOMBRE_AYUDANTE,
                        "--nocapture",
                        "--",
                        "mode=marker",
                    ])
                    .arg(format!("marker={marca}"))
                    .spawn()
                    .expect("hijo marcador");
                std::thread::sleep(Duration::from_secs(30));
                let _ = hijo.wait();
            }
            "marker" => {
                super::super::espera::latir(std::path::Path::new(&marca), Duration::from_secs(20));
            }
            // Deja un nieto con la salida heredada y termina: el nieto sigue
            // con la tubería abierta, así que el lector no ve EOF.
            "nieto" => {
                // La pausa ya no es necesaria: el job se asigna antes de
                // reanudar el proceso (#94). Se conserva como margen.
                std::thread::sleep(Duration::from_millis(300));
                // El nieto tiene que quedar vivo cuando el comando termina: es
                // justo el caso que cuelga la herramienta, así que no se espera.
                #[allow(clippy::zombie_processes)]
                let _nieto = Command::new(std::env::current_exe().expect("exe de pruebas"))
                    .args([
                        "--exact",
                        NOMBRE_AYUDANTE,
                        "--nocapture",
                        "--",
                        "mode=nieto-vivo",
                    ])
                    .arg(format!("marker={marca}"))
                    .spawn()
                    .expect("nieto marcador");
                print!("padre-listo");
            }
            "nieto-vivo" => {
                super::super::espera::latir(std::path::Path::new(&marca), Duration::from_secs(60));
            }
            // Issue #94: crea el nieto apenas arranca, sin la pausa del modo
            // «nieto», y avisa con un archivo de confirmación para que el
            // gancho de la prueba sepa que el nieto ya existe.
            "nieto-ya" => {
                #[allow(clippy::zombie_processes)]
                let _nieto = Command::new(std::env::current_exe().expect("exe de pruebas"))
                    .args([
                        "--exact",
                        NOMBRE_AYUDANTE,
                        "--nocapture",
                        "--",
                        "mode=nieto-corto",
                    ])
                    .arg(format!("marker={marca}"))
                    .spawn()
                    .expect("nieto marcador");
                std::fs::write(format!("{marca}-confirmacion"), "listo").expect("confirmación");
                print!("padre-listo");
            }
            // Nieto de vida corta: late 5 s y sale, para que la prueba no deje
            // procesos vivos si escapa.
            "nieto-corto" => {
                super::super::espera::latir(std::path::Path::new(&marca), Duration::from_secs(5));
            }
            _ => {}
        }
        let _ = std::io::stdout().flush();
    }
}
