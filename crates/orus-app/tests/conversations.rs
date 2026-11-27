//! Contrato.
//!
//! Cada prueba usa una carpeta temporal y archivos escritos a mano: nunca el
//! directorio real de la persona.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Barrier};

use chrono::{DateTime, Utc};
use orus_app::Conversations;
use orus_harness::sessions::{Session, SessionsError, Store, VERSION};
use serde_json::Value;

fn conversations(dir: &Path) -> Conversations {
    Conversations::with_unscoped_store(Store {
        dir: dir.to_path_buf(),
        prefix: "c-".to_owned(),
    })
}

fn fecha(texto: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(texto)
        .unwrap()
        .with_timezone(&Utc)
}

fn mensaje(titulo: &str) -> String {
    format!(
        r#"{{"Role":"user","Content":"{titulo}","Images":null,"ToolCalls":null,"ToolCallID":""}}"#
    )
}

/// Un archivo del formato compartido, con fecha y título controlados.
fn escribir_sesion(dir: &Path, id: &str, title: &str, updated: &str) {
    let json = format!(
        r#"{{"version":{VERSION},"id":"{id}","title":"{title}","created":"{updated}","updated":"{updated}","messages":[{}]}}"#,
        mensaje(title)
    );
    fs::write(dir.join(format!("c-{id}.json")), json).unwrap();
}

fn leer_sesion(dir: &Path, id: &str) -> Session {
    let datos = fs::read(dir.join(format!("c-{id}.json"))).unwrap();
    serde_json::from_slice(&datos).unwrap()
}

fn sesion(id: &str, titulo: &str) -> Session {
    Session {
        version: VERSION,
        id: id.to_owned(),
        owner_id: String::new(),
        org_slug: String::new(),
        title: titulo.to_owned(),
        cwd: String::new(),
        model: String::new(),
        created: Utc::now(),
        updated: Utc::now(),
        messages: vec![orus_core::Message {
            role: "user".to_owned(),
            content: titulo.to_owned(),
            ..orus_core::Message::default()
        }],
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
    }
}

#[test]
#[serial_test::serial]
fn scoped_store_denies_access_until_identity_is_bound() {
    let dir = tempfile::tempdir().unwrap();
    temp_env::with_var("ORUSCRIBE_DATA_DIR", Some(dir.path()), || {
        let conv = Conversations::new();
        let mut sesion = sesion("1", "sin ámbito");
        assert!(matches!(conv.list(), Err(SessionsError::ScopeRequired)));
        assert!(matches!(conv.load("1"), Err(SessionsError::ScopeRequired)));
        assert!(matches!(
            conv.save(&mut sesion),
            Err(SessionsError::ScopeRequired)
        ));
        assert!(matches!(
            conv.delete("1"),
            Err(SessionsError::ScopeRequired)
        ));
    });
}

#[test]
fn bind_migrates_legacy_by_move_without_rewriting() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-123.json");
    let original = br#"{
      "version": 1,
      "id": "123",
      "title": "legacy",
      "created": "2026-01-01T00:00:00Z",
      "updated": "2026-01-01T00:00:00Z",
      "messages": []
    }"#;
    fs::write(&ruta, original).unwrap();
    let conv = conversations(dir.path());

    assert!(conv.bind("usuario-a", "org-a").unwrap());

    assert!(
        !ruta.exists(),
        "el archivo antiguo sigue en la carpeta global"
    );
    let destino = conv.current_store().path("123").unwrap();
    assert_eq!(
        fs::read(destino).unwrap(),
        original,
        "se reescribió el archivo"
    );
    assert_eq!(conv.list().unwrap().len(), 1);
    assert_eq!(conv.load("123").unwrap().title, "legacy");
}

#[test]
fn bind_collision_preserves_both_files_and_does_not_partially_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversations(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let destino = conv.current_store().path("1").unwrap();
    fs::write(&destino, b"destino").unwrap();
    conv.unbind();
    fs::write(dir.path().join("c-1.json"), b"legacy").unwrap();
    fs::write(dir.path().join("c-2.json"), b"otra").unwrap();

    assert!(conv.bind("usuario-a", "org-a").is_err());

    assert_eq!(fs::read(&destino).unwrap(), b"destino");
    assert_eq!(fs::read(dir.path().join("c-1.json")).unwrap(), b"legacy");
    assert_eq!(
        fs::read(dir.path().join("c-2.json")).unwrap(),
        b"otra",
        "una colisión provocó una migración parcial"
    );
}

#[test]
fn binds_concurrentes_migran_legacy_una_sola_vez() {
    const HILOS: usize = 24;
    const ARCHIVOS: usize = 256;

    let dir = tempfile::tempdir().unwrap();
    for id in 0..ARCHIVOS {
        fs::write(dir.path().join(format!("c-{id}.json")), b"{}").unwrap();
    }
    let barrera = Arc::new(Barrier::new(HILOS));
    let handles = (0..HILOS)
        .map(|_| {
            let dir = dir.path().to_path_buf();
            let barrera = Arc::clone(&barrera);
            std::thread::spawn(move || {
                let conv = conversations(&dir);
                barrera.wait();
                conv.bind("usuario-a", "org-a").map(|_| ())
            })
        })
        .collect::<Vec<_>>();

    for handle in handles {
        handle
            .join()
            .expect("hilo de migración")
            .expect("una migración concurrente no debe perder el archivo");
    }

    let conv = conversations(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let migrados = fs::read_dir(conv.current_store().dir)
        .unwrap()
        .filter(|entrada| {
            entrada
                .as_ref()
                .is_ok_and(|entrada| entrada.file_name().to_string_lossy().starts_with("c-"))
        })
        .count();
    assert_eq!(migrados, ARCHIVOS);
    assert!(
        fs::read_dir(dir.path())
            .unwrap()
            .find(|entrada| entrada
                .as_ref()
                .is_ok_and(|entrada| entrada.file_name().to_string_lossy().starts_with("c-")))
            .is_none(),
        "quedaron archivos legacy en la carpeta global"
    );
}

#[test]
fn scope_separates_users_and_organizations_for_list_open_delete_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversations(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let mut propia = sesion("1", "secreta");
    conv.save(&mut propia).unwrap();
    assert_eq!(propia.owner_id, "usuario-a");
    assert_eq!(propia.org_slug, "org-a");

    for (usuario, org) in [("usuario-b", "org-a"), ("usuario-a", "org-b")] {
        assert!(conv.bind(usuario, org).unwrap());
        assert!(
            conv.list().unwrap().is_empty(),
            "{usuario}/{org} ve historial ajeno"
        );
        assert!(
            conv.load("1").is_err(),
            "{usuario}/{org} abre historial ajeno"
        );
        conv.delete("1").unwrap();
        assert!(
            matches!(conv.save(&mut propia), Err(SessionsError::OwnerMismatch)),
            "{usuario}/{org} guarda una sesión ajena"
        );
    }

    assert!(conv.bind("usuario-a", "org-a").unwrap());
    assert!(!conv.bind("usuario-a", "org-a").unwrap());
    assert_eq!(
        conv.list().unwrap().len(),
        1,
        "el dueño perdió su historial"
    );
    assert_eq!(conv.load("1").unwrap().title, "secreta");
}

#[test]
fn explicit_owner_mismatch_cannot_be_listed_opened_saved_or_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversations(dir.path());
    conv.bind("usuario-a", "org-a").unwrap();
    let mut ajena = sesion("2", "ajena");
    ajena.owner_id = "usuario-b".to_owned();
    ajena.org_slug = "org-a".to_owned();
    conv.current_store().save(Some(&mut ajena)).unwrap();

    assert!(conv.list().unwrap().is_empty());
    assert!(matches!(conv.load("2"), Err(SessionsError::OwnerMismatch)));
    assert!(matches!(
        conv.save(&mut ajena),
        Err(SessionsError::OwnerMismatch)
    ));
    assert!(matches!(
        conv.delete("2"),
        Err(SessionsError::OwnerMismatch)
    ));
    conv.clear().unwrap();
    assert!(
        conv.current_store().path("2").unwrap().exists(),
        "borrar todas eliminó una sesión con propietario ajeno"
    );
}

#[test]
fn clear_all_only_runs_for_explicit_uninstall_and_removes_every_scope() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversations(dir.path());
    for (usuario, org, id) in [("usuario-a", "org-a", "1"), ("usuario-b", "org-b", "2")] {
        conv.bind(usuario, org).unwrap();
        conv.save(&mut sesion(id, "guardada")).unwrap();
    }

    conv.clear_all().unwrap();

    assert!(
        !dir.path().exists(),
        "quedaron conversaciones de alguna cuenta"
    );
}

#[test]
fn list_is_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    escribir_sesion(dir.path(), "100", "vieja", "2026-11-11T10:00:00Z");
    escribir_sesion(dir.path(), "200", "nueva", "2026-11-11T11:00:00Z");

    let lista = conversations(dir.path()).list().unwrap();
    let ids: Vec<&str> = lista.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, ["200", "100"]);
    assert_eq!(lista[0].title, "nueva");
    assert_eq!(lista[0].at, fecha("2026-11-11T11:00:00Z"));
    assert_eq!(lista[0].messages, 1);

    let valor = serde_json::to_value(&lista[0]).unwrap();
    assert_eq!(valor["id"], "200");
    assert_eq!(valor["at"], "2026-11-11T11:00:00Z");
    assert_eq!(valor["messages"], 1);
}

#[test]
fn delete_one_keeps_others() {
    let dir = tempfile::tempdir().unwrap();
    escribir_sesion(dir.path(), "1", "uno", "2026-11-11T10:00:00Z");
    escribir_sesion(dir.path(), "2", "dos", "2026-11-11T11:00:00Z");
    escribir_sesion(dir.path(), "3", "tres", "2026-11-11T12:00:00Z");
    let conv = conversations(dir.path());

    conv.delete("2").unwrap();

    let ids: Vec<String> = conv
        .list()
        .unwrap()
        .into_iter()
        .map(|info| info.id)
        .collect();
    assert_eq!(ids, ["3", "1"]);
    assert!(conv.load("2").is_err(), "la conversación borrada se carga");
    assert!(conv.load("1").is_ok(), "se borró una conversación de más");
}

#[test]
fn delete_all_clears() {
    let dir = tempfile::tempdir().unwrap();
    escribir_sesion(dir.path(), "1", "uno", "2026-11-11T10:00:00Z");
    escribir_sesion(dir.path(), "2", "dos", "2026-11-11T11:00:00Z");
    let ajeno = dir.path().join("nota.txt");
    fs::write(&ajeno, b"no tocar").unwrap();
    let conv = conversations(dir.path());

    conv.delete("").unwrap();

    assert!(conv.list().unwrap().is_empty());
    assert!(!dir.path().join("c-1.json").exists());
    assert!(!dir.path().join("c-2.json").exists());
    assert!(ajeno.exists(), "delete(\"\") borró un archivo ajeno");
}

#[test]
fn migrates_legacy_file() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-123.json");
    let legacy = format!(
        r#"{{"id":"123","title":"hola","at":"2026-11-11T10:00:00Z","messages":[{}],"tokens_in":3,"tokens_out":4}}"#,
        mensaje("hola")
    );
    fs::write(&ruta, legacy).unwrap();
    let conv = conversations(dir.path());

    let lista = conv.list().unwrap();
    assert_eq!(lista.len(), 1);
    assert_eq!(lista[0].id, "123");
    assert_eq!(lista[0].title, "hola");
    assert_eq!(lista[0].messages, 1);

    let cargada = conv.load("123").unwrap();
    assert_eq!(cargada.version, VERSION);
    assert_eq!(cargada.created, fecha("2026-11-11T10:00:00Z"));
    assert_eq!((cargada.tokens_in, cargada.tokens_out), (3, 4));
    assert_eq!(cargada.messages.len(), 1);

    let migrado: Value = serde_json::from_slice(&fs::read(&ruta).unwrap()).unwrap();
    assert_eq!(migrado["version"], VERSION);
    assert!(
        migrado.get("at").is_none(),
        "el archivo conserva el campo viejo"
    );

    // Idempotente: la segunda pasada no reescribe nada.
    let antes = fs::read(&ruta).unwrap();
    conv.migrate();
    assert_eq!(fs::read(&ruta).unwrap(), antes);
}

#[test]
fn leaves_versioned_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-77.json");
    let original = br#"{"version":99,"id":"77","title":"futuro","created":"2026-11-11T10:00:00Z","updated":"2026-11-11T10:00:00Z","messages":[],"campo_nuevo":"no perder"}"#;
    fs::write(&ruta, original).unwrap();
    let conv = conversations(dir.path());

    assert!(
        conv.list().unwrap().is_empty(),
        "una versión futura no se lista"
    );

    assert_eq!(
        fs::read(&ruta).unwrap(),
        original,
        "migrate reescribió un archivo versionado"
    );
}

#[test]
fn skips_empty_legacy_file() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("c-9.json");
    let original = br#"{"id":"9","title":"","at":"2026-11-11T10:00:00Z","messages":[]}"#;
    fs::write(&ruta, original).unwrap();
    let conv = conversations(dir.path());

    conv.migrate();

    assert_eq!(
        fs::read(&ruta).unwrap(),
        original,
        "migrate tocó un archivo sin conversación"
    );
    assert!(conv.list().unwrap().is_empty());
    assert_eq!(leer_sesion(dir.path(), "9").version, 0);
}

#[test]
fn new_id_is_unique() {
    let dir = tempfile::tempdir().unwrap();
    let conv = conversations(dir.path());

    let uno = conv.new_id();
    let otro = conv.new_id();

    assert_ne!(uno, otro, "dos conversaciones seguidas comparten id");
    for id in [&uno, &otro] {
        assert!(!id.is_empty());
        assert!(id.bytes().all(|byte| byte.is_ascii_digit()));
        assert!(id.parse::<i64>().is_ok());
    }
}

/// Una conversación vieja que no se puede migrar (un mensaje con un campo de
/// tipo raro, un disco lleno) sigue en la lista como ilegible: desaparecer sin
/// decir nada es peor que mostrarla rota.
#[test]
fn una_conversacion_vieja_que_no_migra_sigue_en_la_lista() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let rota = dir.path().join("c-77.json");
    fs::write(
        &rota,
        br#"{"id":"77","title":"vieja","at":"2026-01-01T00:00:00Z","messages":[{"Role":"user","Content":"hola","Images":null,"ToolCalls":null,"ToolCallID":123}]}"#,
    )
    .expect("archivo viejo");
    escribir_sesion(dir.path(), "78", "Buena", "2026-01-02T00:00:00Z");

    let lista = conversations(dir.path()).list().expect("listar");
    let ids: Vec<&str> = lista.iter().map(|c| c.id.as_str()).collect();

    assert!(ids.contains(&"78"), "falta la buena: {ids:?}");
    assert!(ids.contains(&"77"), "la vieja desapareció: {ids:?}");
    let vieja = lista.iter().find(|c| c.id == "77").unwrap();
    assert_eq!(vieja.title, "Conversación ilegible");
}

#[test]
fn una_conversacion_actual_ilegible_sigue_en_la_lista() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    fs::write(
        dir.path().join("c-77.json"),
        br#"{"version":1,"id":"77","title":"rota","created":"2026-01-01T00:00:00Z","updated":"2026-01-01T00:00:00Z","messages":[{"Role":"user""#,
    )
    .expect("archivo truncado");
    fs::write(
        dir.path().join("c-78.json"),
        br#"{"version":1,"id":"78","title":"rota","created":"2026-01-01T00:00:00Z","updated":"2026-01-01T00:00:00Z","messages":"no es una lista"}"#,
    )
    .expect("archivo con campos rotos");
    escribir_sesion(dir.path(), "79", "Buena", "2026-01-02T00:00:00Z");

    let lista = conversations(dir.path()).list().expect("listar");
    let ids: Vec<&str> = lista.iter().map(|c| c.id.as_str()).collect();
    assert!(ids.contains(&"79"), "falta la buena: {ids:?}");
    for id in ["77", "78"] {
        let rota = lista
            .iter()
            .find(|c| c.id == id)
            .expect("sigue en la lista");
        assert_eq!(rota.title, "Conversación ilegible");
    }
}

/// #95: `list()` no puede releer y reparsear todos los archivos en cada
/// llamada. Con el directorio sin cambios (mismo nombre, tamaño y fecha de
/// modificación), la segunda lista sale del cache y ni siquiera remigra.
#[test]
fn list_no_reparsea_un_directorio_sin_cambios() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let ruta = dir.path().join("c-1.json");
    let legacy = r#"{"title":"vieja","at":"2026-11-11T10:00:00Z","messages":[{"Role":"user","Content":"hola","Images":null,"ToolCalls":null,"ToolCallID":""}]}"#;
    fs::write(&ruta, legacy).expect("archivo viejo");
    let conv = conversations(dir.path());

    let lista = conv.list().expect("la primera lista migra");
    assert_eq!(lista.len(), 1, "la legacy se migra y se lista");

    // El mismo contenido legacy, al mismo tamaño y con la misma fecha que
    // dejó la migración: para el directorio, nada cambió.
    let meta = fs::metadata(&ruta).expect("metadata tras migrar");
    let tamano = usize::try_from(meta.len()).expect("tamaño");
    let modificado = meta.modified().expect("fecha");
    let mut mismo = legacy.as_bytes().to_vec();
    assert!(tamano >= mismo.len(), "la migración agregó campos");
    mismo.resize(tamano, b' ');
    fs::write(&ruta, &mismo).expect("reescribir legacy");
    let archivo = fs::File::options()
        .write(true)
        .open(&ruta)
        .expect("abrir para fijar la fecha");
    archivo
        .set_times(fs::FileTimes::new().set_modified(modificado))
        .expect("fijar la fecha");

    let lista2 = conv.list().expect("la segunda lista");
    assert_eq!(lista, lista2, "la lista cambió sin cambios en el disco");
    let despues = fs::read_to_string(&ruta).expect("releer");
    assert!(
        !despues.contains("\"version\""),
        "list() reparseó y remigró un directorio que no cambió"
    );
}

/// El cache no puede ocultar cambios reales: una conversación nueva aparece
/// y una borrada desaparece (#95).
#[test]
fn list_refleja_los_cambios_del_directorio() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    escribir_sesion(dir.path(), "1", "uno", "2026-11-11T10:00:00Z");
    let conv = conversations(dir.path());
    assert_eq!(conv.list().expect("listar").len(), 1);

    escribir_sesion(dir.path(), "2", "dos", "2026-11-11T11:00:00Z");
    let lista = conv.list().expect("listar tras escribir");
    let ids: Vec<&str> = lista.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["2", "1"], "la conversación nueva no apareció");

    conv.delete("1").expect("borrar");
    let lista = conv.list().expect("listar tras borrar");
    let ids: Vec<&str> = lista.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["2"], "la conversación borrada sigue apareciendo");
}
