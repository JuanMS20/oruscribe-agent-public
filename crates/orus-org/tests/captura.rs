//! Contrato de la puesta al día: `git log` guionado, metas y digests.
//!
//! Los métodos MCP usan el [`Fake`] de `comun`; `git log` corre contra el git
//! falso guionado, así que el llamador y el parser se ejercitan siempre, sin
//! saltos silenciosos que dejen el gate en verde (#130).

mod comun;

use std::time::{Duration, Instant};

use chrono::{Datelike, Utc};
use orus_org::captura::{self, parse_git_log};
use orus_org::{DigestItem, DigestSource, GoalInput};
use serde_json::json;

use comun::{Fake, assert_llamadas};

// ---------------------------------------------------------------------------
// Parser de git log
// ---------------------------------------------------------------------------

// git log separa commits con \x1e y campos con \x1f. Un parser que se coma el
// último commit o mezcle un cuerpo vacío deja la puesta al día a medias.
#[test]
fn parse_git_log_conserva_cada_commit() {
    let raw = "abc123\x1f2026-11-04T19:06:42-05:00\x1fPrimer cambio\x1fDetalle del primer cambio\n\n\x1e\
               def456\x1f2026-11-04T18:00:00-05:00\x1fSegundo cambio\x1f\x1e";
    let items = parse_git_log(raw);
    assert_eq!(items.len(), 2, "commits: {items:?}");
    assert_eq!(items[0].title, "Primer cambio");
    assert_eq!(items[0].r#ref, "abc123");
    assert_eq!(items[0].summary, "Detalle del primer cambio");
    assert_eq!(items[1].title, "Segundo cambio");
    assert_eq!(items[1].summary, "");
    assert_eq!(items[0].at, "2026-11-04T19:06:42-05:00");
    assert_eq!(items[0].state, "done");
    assert_eq!(items[0].kind, "commit");
}

#[test]
fn parse_git_log_salta_entrada_vacia() {
    assert!(parse_git_log("\n\n").is_empty());
    // Sin separadores de campo no hay commit, y un título vacío tampoco cuenta.
    assert!(parse_git_log("abc\x1f2026-11-04T19:06:42-05:00\x1f\x1e").is_empty());
    assert!(parse_git_log("abc\x1f2026-11-04T19:06:42-05:00\x1e").is_empty());
}

// El contrato corta por bytes y puede partir un rune; Rust corta en la frontera
// anterior para no producir texto inválido. En ASCII el resultado es el mismo.
#[test]
fn parse_git_log_corta_en_frontera_de_rune() {
    let title = format!("{}é", "a".repeat(299));
    let summary = format!("{}é", "b".repeat(1999));
    let raw = format!("ref\x1fat\x1f{title}\x1f{summary}\x1e");

    let items = parse_git_log(&raw);

    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "a".repeat(299));
    assert_eq!(items[0].summary, "b".repeat(1999));
    assert!(items[0].title.len() <= 300);
    assert!(items[0].summary.len() <= 2000);
}

// ---------------------------------------------------------------------------
// git log contra el git falso
// ---------------------------------------------------------------------------

#[test]
fn git_log_rechaza_carpeta_inexistente() {
    let base = tempfile::tempdir().unwrap();
    let missing = base.path().join("no-existe");
    let missing = missing.to_str().unwrap();

    let error = captura::git_log(missing, None).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!("esa carpeta no existe: {missing}")
    );
}

#[test]
fn git_log_lee_commits_del_repo() {
    let _guarda = comun::git_falso();
    let dir = tempfile::tempdir().unwrap();
    comun::repo_con_salida(dir.path(), &comun::registros(1));

    let source = captura::git_log(
        dir.path().to_str().unwrap(),
        Some(Utc::now() - chrono::Duration::hours(1)),
    )
    .unwrap();

    assert_eq!(
        source.items.as_ref().map(Vec::len),
        Some(1),
        "items: {:?}",
        source.items
    );
    assert_eq!(source.items.as_ref().unwrap()[0].title, "t0");
    assert_eq!(
        source.name,
        dir.path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    );
    assert_eq!(
        serde_json::to_value(&source).unwrap()["truncated"],
        json!(false),
        "un repo con un commit no está truncado"
    );
}

#[test]
fn git_log_sin_commits_dice_desde_cuando() {
    let _guarda = comun::git_falso();
    let dir = tempfile::tempdir().unwrap();
    comun::repo_con_salida(dir.path(), b"");
    let since = Utc::now() + chrono::Duration::days(1);

    let error = captura::git_log(dir.path().to_str().unwrap(), Some(since)).unwrap_err();

    let fecha = format!("{} {} {}", since.day(), since.format("%b"), since.year());
    assert_eq!(
        error.to_string(),
        format!("no hay commits en esa carpeta desde {fecha}")
    );
}

#[test]
fn git_log_pide_max_count_con_margen_sobre_el_tope() {
    let _guarda = comun::git_falso();
    let repo = tempfile::tempdir().unwrap();
    comun::repo_con_salida(repo.path(), &comun::registros(201));

    let fuente = captura::git_log(
        repo.path().to_str().unwrap(),
        Some(Utc::now() - chrono::Duration::hours(1)),
    )
    .expect("el git falso responde con commits");

    assert_eq!(
        fuente.items.as_ref().map(Vec::len),
        Some(200),
        "el parser conserva su tope de 200"
    );
    let args = comun::argumentos(repo.path());
    let tope = args
        .lines()
        .find_map(|linea| linea.strip_prefix("--max-count="))
        .and_then(|valor| valor.parse::<usize>().ok())
        .expect("git no recibió --max-count: la salida se lee sin tope en la fuente");
    assert!(
        tope > 200 && tope <= 1000,
        "el tope del comando debe dar margen sobre los 200 del parser: {tope}"
    );
}

#[test]
fn git_log_con_fallo_de_git_conserva_el_stderr() {
    let _guarda = comun::git_falso();
    let repo = tempfile::tempdir().unwrap();
    comun::repo_con_modo(repo.path(), "fallo");

    let error = captura::git_log(
        repo.path().to_str().unwrap(),
        Some(Utc::now() - chrono::Duration::hours(1)),
    )
    .unwrap_err();

    assert!(
        error.to_string().contains("fallo guionado"),
        "el stderr de git llega al error: {error}"
    );
}

#[test]
fn git_log_avisa_del_corte_al_llamador() {
    let _guarda = comun::git_falso();

    let largo = tempfile::tempdir().unwrap();
    comun::repo_con_salida(largo.path(), &comun::registros(201));
    let fuente = captura::git_log(largo.path().to_str().unwrap(), None).unwrap();
    assert_eq!(
        serde_json::to_value(&fuente).unwrap()["truncated"],
        json!(true),
        "el corte a 200 commits tiene que llegar al modelo, no solo a stderr"
    );

    let corto = tempfile::tempdir().unwrap();
    comun::repo_con_salida(corto.path(), &comun::registros(3));
    let fuente = captura::git_log(corto.path().to_str().unwrap(), None).unwrap();
    assert_eq!(
        serde_json::to_value(&fuente).unwrap()["truncated"],
        json!(false)
    );
}

// El plazo de git_log: un git que no responde debe cortarse y el proceso debe
// morir, no quedarse corriendo hasta terminar solo (issue #97, residual E).
#[test]
fn git_log_con_git_colgado_se_corta_y_el_proceso_muere() {
    let _guarda = comun::git_falso();
    let repo = tempfile::tempdir().unwrap();
    comun::repo_con_modo(repo.path(), "colgado");

    let inicio = Instant::now();
    let resultado = captura::git_log_con_plazo(
        repo.path().to_str().unwrap(),
        Some(Utc::now() - chrono::Duration::hours(1)),
        Duration::from_millis(500),
    );
    assert!(
        inicio.elapsed() < Duration::from_secs(10),
        "git_log esperó a git en vez de cortar: {:?}",
        inicio.elapsed()
    );
    let error = resultado.expect_err("un git colgado debe dar error, no esperar a que termine");
    assert!(
        error.to_string().contains("500 ms"),
        "el error dice el plazo que se venció: {error}"
    );

    // El latido del git falso prueba que el proceso murió: si siguiera vivo,
    // seguiría escribiendo una línea por segundo.
    let vivos = comun::latidos(repo.path());
    assert!(vivos > 0, "el git falso nunca latió");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(
        comun::latidos(repo.path()),
        vivos,
        "el proceso git sigue vivo después del corte"
    );
}

// ---------------------------------------------------------------------------
// Metas
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_goal_arma_los_argumentos_del_contrato() {
    let fake = Fake::texto(&[
        r#"{"goal": {"id": "g1", "title": "Meta"}}"#,
        r#"{"goal_id": "g9"}"#,
        r#"{"id": "g2"}"#,
        r#"{"goal": {"id": "g3"}}"#,
    ]);

    let goal = captura::create_goal(
        &fake,
        GoalInput {
            title: "  Meta  ".to_owned(),
            description: "  detalle  ".to_owned(),
            due_date: "2026-12-01".to_owned(),
            team_id: "t1".to_owned(),
            period_id: "p1".to_owned(),
            weight: 2.5,
            is_primary: true,
            milestones: Some(vec!["m1".to_owned()]),
            workers: Some(vec!["u1".to_owned()]),
        },
    )
    .await
    .unwrap();
    assert_eq!(goal.id, "g1");

    // El id cae del nivel superior y conserva la descripción original, no la
    // recortada que viajó al servidor.
    let fallback = captura::create_goal(
        &fake,
        GoalInput {
            title: "  Meta  ".to_owned(),
            description: "  detalle  ".to_owned(),
            due_date: "2026-12-01".to_owned(),
            ..GoalInput::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (
            fallback.id.as_str(),
            fallback.title.as_str(),
            fallback.description.as_str(),
            fallback.due_date.as_deref()
        ),
        ("g9", "Meta", "  detalle  ", Some("2026-12-01"))
    );

    let suelto = captura::create_goal(
        &fake,
        GoalInput {
            title: "Meta".to_owned(),
            ..GoalInput::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(suelto.id, "g2");

    // Un solo milestone no viaja: milestones y workers van juntos o no van.
    captura::create_goal(
        &fake,
        GoalInput {
            title: "Meta".to_owned(),
            milestones: Some(vec!["m1".to_owned()]),
            ..GoalInput::default()
        },
    )
    .await
    .unwrap();

    assert_llamadas(
        &fake.calls(),
        &[
            (
                "create_goal",
                json!({
                    "title": "Meta",
                    "description": "detalle",
                    "due_date": "2026-12-01",
                    "team_id": "t1",
                    "period_id": "p1",
                    "weight": 2.5,
                    "is_primary": true,
                    "milestones": ["m1"],
                    "workers": ["u1"]
                }),
            ),
            (
                "create_goal",
                json!({
                    "title": "Meta",
                    "description": "detalle",
                    "due_date": "2026-12-01"
                }),
            ),
            ("create_goal", json!({"title": "Meta"})),
            ("create_goal", json!({"title": "Meta"})),
        ],
    );
}

#[tokio::test]
async fn validaciones_no_llaman_al_servidor() {
    let fake = Fake::texto(&[]);

    let error = captura::create_goal(
        &fake,
        GoalInput {
            title: "   ".to_owned(),
            ..GoalInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "la meta necesita un título");

    let sin_id = Fake::texto(&["{}"]);
    let error = captura::create_goal(
        &sin_id,
        GoalInput {
            title: "Meta".to_owned(),
            ..GoalInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "create_goal: sin id en la respuesta");

    let error = captura::propose_digest(&fake, "  ", &[]).await.unwrap_err();
    assert_eq!(error.to_string(), "falta la fecha desde la que buscar");
    let error = captura::propose_digest(&fake, "2026-11-01", &[])
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "no hay trabajo que proponer");
    let error = captura::apply_digest(&fake, "", &["c1".to_owned()])
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "no hay nada seleccionado");
    let error = captura::apply_digest(&fake, "d1", &[]).await.unwrap_err();
    assert_eq!(error.to_string(), "no hay nada seleccionado");

    let sin_periodo = Fake::texto(&[r#"{"period": {"name": "Sprint"}}"#]);
    let error = orus_org::tareas::create_period(
        &sin_periodo,
        &orus_org::PeriodInput {
            name: "Sprint".to_owned(),
            start_date: "2026-11-01".to_owned(),
            end_date: "2026-11-15".to_owned(),
            ..orus_org::PeriodInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "create_period: sin id en la respuesta");

    assert!(fake.calls().is_empty(), "las validaciones no llaman");
}

// ---------------------------------------------------------------------------
// Digests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn digest_arma_argumentos_y_lee_el_borrador() {
    let fake = Fake::texto(&[
        r#"{
            "digest_id": "d1",
            "expires_at": "2026-11-12T00:00:00Z",
            "candidates": [{"id": "c1", "suggested_goal": {"id": "g1", "title": "Meta", "score": 0.8}}],
            "next_step": "revisa"
        }"#,
        "listo",
    ]);
    let sources = [DigestSource {
        name: "repo".to_owned(),
        items: Some(vec![DigestItem {
            kind: "commit".to_owned(),
            title: "uno".to_owned(),
            summary: String::new(),
            r#ref: "abc".to_owned(),
            at: "2026-11-04T19:06:42-05:00".to_owned(),
            state: "done".to_owned(),
        }]),
        truncated: false,
    }];

    let digest = captura::propose_digest(&fake, "2026-11-01", &sources)
        .await
        .unwrap();
    assert_eq!(
        (digest.id.as_str(), digest.next_step.as_str()),
        ("d1", "revisa")
    );
    let candidates = digest.candidates.as_ref().unwrap();
    assert_eq!(
        candidates[0]
            .suggested_goal
            .as_ref()
            .map(|goal| goal.title.as_str()),
        Some("Meta")
    );

    let texto = captura::apply_digest(&fake, "d1", &["c1".to_owned(), "c2".to_owned()])
        .await
        .unwrap();
    assert_eq!(texto, "listo");

    assert_llamadas(
        &fake.calls(),
        &[
            (
                "propose_work_digest",
                json!({
                    "since": "2026-11-01",
                    "sources": [{
                        "name": "repo",
                        "items": [{
                            "kind": "commit",
                            "title": "uno",
                            "ref": "abc",
                            "at": "2026-11-04T19:06:42-05:00",
                            "state": "done"
                        }],
                        "truncated": false
                    }]
                }),
            ),
            (
                "apply_work_digest",
                json!({"digest_id": "d1", "accept": ["c1", "c2"]}),
            ),
        ],
    );
}
