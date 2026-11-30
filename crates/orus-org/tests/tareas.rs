//! Contrato de tareas, metas, periodos, actividad y equipos.

mod comun;

use chrono::{DateTime, Duration, Utc};
use orus_org::{OrgError, PeriodInput, Status, TaskInput, tareas};
use serde_json::{Value, json};

use comun::{Fake, assert_llamadas};

#[tokio::test]
async fn goals_normaliza_progreso_y_no_inventa_celdas() {
    // pct y progress_pct son el mismo dato con dos nombres; my_tasks llena las
    // celdas solo cuando el servidor no las manda.
    let fake = Fake::texto(&[
        r#"{"goals": [
            {"id": "g1", "progress_pct": 0, "pct": 60},
            {"id": "g2", "progress_pct": 40, "pct": 0},
            {"id": "g3", "mode": "auto", "my_tasks": [
                {"id": "t1", "status": "done"},
                {"id": "t2", "status": "pending"},
                {"id": "t3", "status": "done"}
            ]}
        ]}"#,
        r#"{"goals": [
            {"id": "g1", "mode": "auto", "cells_total": 0, "cells_done": 0, "my_tasks": [
                {"id": "t1", "status": "done"},
                {"id": "t2", "status": "pending"}
            ]}
        ]}"#,
        r#"{"goals": [
            {"id": "g1", "mode": "manual", "my_tasks": [
                {"id": "t1", "status": "done"},
                {"id": "t2", "status": "done"}
            ]}
        ]}"#,
    ]);

    let goals = tareas::goals(&fake).await.unwrap();
    assert_eq!((goals[0].progress_pct, goals[0].percent), (60.0, 60.0));
    assert_eq!((goals[1].progress_pct, goals[1].percent), (40.0, 40.0));
    assert_eq!((goals[2].cells_done, goals[2].cells_total), (2, 3));

    let explicitos = tareas::goals(&fake).await.unwrap();
    assert_eq!(
        (explicitos[0].cells_done, explicitos[0].cells_total),
        (0, 0),
        "cero explícito no es campo ausente"
    );
    let manual = tareas::goals(&fake).await.unwrap();
    assert_eq!(
        (manual[0].cells_done, manual[0].cells_total),
        (0, 0),
        "en modo manual las celdas no se deducen"
    );

    assert_llamadas(
        &fake.calls(),
        &[
            ("list_goals", json!({})),
            ("list_goals", json!({})),
            ("list_goals", json!({})),
        ],
    );
}

#[tokio::test]
async fn goals_cae_a_get_my_goals_si_list_goals_falla() {
    let fake = comun::Fake::with(vec![
        comun::Answer::Error("no existe".to_owned()),
        comun::Answer::Text(r#"{"goals": [{"id": "g1", "pct": 25}]}"#.to_owned()),
    ]);

    let goals = tareas::goals(&fake).await.unwrap();
    assert_eq!((goals.len(), goals[0].progress_pct), (1, 25.0));
    assert_llamadas(
        &fake.calls(),
        &[("list_goals", json!({})), ("get_my_goals", json!({}))],
    );
}

#[tokio::test]
async fn goal_detail_rellena_del_nivel_superior_y_no_pisa_lo_de_la_meta() {
    let fake = Fake::texto(&[
        r#"{
            "goal": {"id": "g1", "needs_attention": false},
            "progress_pct": 55,
            "cells_done": 2,
            "cells_total": 5,
            "mode": "manual",
            "per_worker": [{"pct": 40, "done": 2, "name": "Ana", "total": 5, "worker_id": "u1"}],
            "needs_attention": true
        }"#,
        r#"{
            "goal": {"id": "g1", "progress_pct": 70, "cells_done": 7, "cells_total": 10,
                     "mode": "auto", "per_worker": [{"pct": 1, "done": 1, "name": "B", "total": 1, "worker_id": "u2"}]},
            "progress_pct": 10,
            "cells_done": 1,
            "cells_total": 10,
            "mode": "manual",
            "needs_attention": false
        }"#,
    ]);

    let detail = tareas::goal_detail(&fake, "g1").await.unwrap();
    assert_eq!(
        (
            detail.goal.progress_pct,
            detail.goal.percent,
            detail.goal.cells_done,
            detail.goal.cells_total,
            detail.goal.mode.as_str()
        ),
        (55.0, 55.0, 2, 5, "manual")
    );
    assert_eq!(detail.goal.per_worker.as_ref().map(Vec::len), Some(1));
    assert!(detail.goal.needs_attention);

    let propio = tareas::goal_detail(&fake, "g1").await.unwrap();
    assert_eq!(
        (
            propio.goal.progress_pct,
            propio.goal.cells_done,
            propio.goal.cells_total,
            propio.goal.mode.as_str()
        ),
        (70.0, 7, 10, "auto"),
        "la meta no se pisa con el nivel superior"
    );
    assert_eq!(
        propio
            .goal
            .per_worker
            .as_ref()
            .and_then(|rows| rows.first()),
        Some(&orus_org::WorkerProgress {
            pct: 1.0,
            done: 1,
            name: "B".to_owned(),
            total: 1,
            worker_id: "u2".to_owned(),
        })
    );

    assert_llamadas(
        &fake.calls(),
        &[
            ("get_goal", json!({"goal_id": "g1"})),
            ("get_goal", json!({"goal_id": "g1"})),
        ],
    );
}

#[tokio::test]
async fn periodos_arman_los_argumentos_y_validan() {
    let fake = Fake::texto(&[
        r#"{"periods": [{"id": "p1", "name": "Sprint 1"}]}"#,
        r#"{"period": {"id": "p1", "name": "Sprint 1"}}"#,
    ]);

    let periods = tareas::periods(&fake).await.unwrap();
    assert_eq!(periods[0].name, "Sprint 1");

    let period = tareas::create_period(
        &fake,
        &PeriodInput {
            name: "  Sprint 1  ".to_owned(),
            start_date: "2026-11-01".to_owned(),
            end_date: "2026-11-15".to_owned(),
            kind: String::new(),
            team_id: "t1".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(period.id, "p1");

    let error = tareas::create_period(
        &fake,
        &PeriodInput {
            name: "   ".to_owned(),
            start_date: "2026-11-01".to_owned(),
            end_date: "2026-11-15".to_owned(),
            ..PeriodInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "el periodo necesita nombre, inicio y fin"
    );

    assert_llamadas(
        &fake.calls(),
        &[
            ("list_periods", json!({})),
            (
                "create_period",
                json!({"name": "Sprint 1", "start_date": "2026-11-01", "end_date": "2026-11-15", "team_id": "t1"}),
            ),
        ],
    );
}

#[tokio::test]
async fn actividad_usa_siete_dias_y_respeta_el_limite() {
    let fake = Fake::texto(&[
        r#"{"events": [{"type": "task_updated"}], "count": 1, "total": 9, "has_more": true, "truncated": true, "next_offset": 1}"#,
        r#"{"events": []}"#,
    ]);

    let page = tareas::activity(&fake, None, 0).await.unwrap();
    assert_eq!(page.items.len(), 1);
    let valor = serde_json::to_value(&page).unwrap();
    assert_eq!(
        (
            valor["has_more"].clone(),
            valor["truncated"].clone(),
            valor["next_offset"].clone(),
            valor["total"].clone()
        ),
        (json!(true), json!(true), json!(1), json!(9))
    );

    let since = DateTime::parse_from_rfc3339("2026-11-04T19:06:42-05:00")
        .unwrap()
        .with_timezone(&Utc);
    tareas::activity(&fake, Some(since), 100).await.unwrap();

    let calls = fake.calls();
    assert_eq!(calls[0].0, "get_activity");
    let args = &calls[0].1;
    assert_eq!(
        args.get("limit").and_then(Value::as_u64),
        Some(50),
        "limit fuera de rango usa el de por defecto"
    );
    let desde = DateTime::parse_from_rfc3339(
        args.get("since")
            .and_then(Value::as_str)
            .expect("since de actividad"),
    )
    .expect("since rfc3339")
    .with_timezone(&Utc);
    assert!(
        (desde - (Utc::now() - Duration::days(7)))
            .num_seconds()
            .abs()
            <= 5
    );
    assert_eq!(
        Value::Object(calls[1].1.clone()),
        json!({"since": "2026-11-05T00:06:42Z", "limit": 100})
    );
}

#[tokio::test]
async fn decisions_recorta_la_busqueda_y_ajusta_el_limite() {
    let fake = Fake::texto(&[r#"{"results": [{"id": "d1"}]}"#, r#"{"results": []}"#]);

    tareas::decisions(&fake, "  meta  ", 0).await.unwrap();
    tareas::decisions(&fake, "   ", 51).await.unwrap();

    assert_llamadas(
        &fake.calls(),
        &[
            ("search_decisions", json!({"limit": 20, "query": "meta"})),
            ("search_decisions", json!({"limit": 20})),
        ],
    );
}

#[tokio::test]
async fn equipos_y_menciones_arman_los_argumentos() {
    let fake = Fake::texto(&[
        r#"{"teams": [{"id": "t1", "name": "Equipo"}]}"#,
        r#"{"mentions": [{"id": "m1", "body": "hola"}], "count": 1, "total": 8, "has_more": true, "next_offset": 1}"#,
    ]);

    let teams = tareas::team_status(&fake).await.unwrap();
    assert_eq!(teams[0].name, "Equipo");
    let mentions = tareas::mentions(&fake).await.unwrap();
    assert_eq!(mentions.items[0].body, "hola");
    assert_eq!(
        (mentions.has_more, mentions.next_offset, mentions.total),
        (true, 1, 8)
    );

    assert_llamadas(
        &fake.calls(),
        &[
            ("get_team_status", json!({})),
            ("get_my_mentions", json!({})),
        ],
    );
}

#[tokio::test]
async fn create_task_arma_los_argumentos_y_valida() {
    let fake = Fake::texto(&[
        r#"{"task": {"id": "t1", "title": "Portar"}}"#,
        r#"{"task": {"id": ""}}"#,
    ]);

    let task = tareas::create_task(
        &fake,
        &TaskInput {
            title: "  Portar  ".to_owned(),
            description: "  Desde la app  ".to_owned(),
            priority: "high".to_owned(),
            status: "pending".to_owned(),
            due_date: "2026-12-01".to_owned(),
            start_date: "2026-11-01".to_owned(),
            goal_id: "g1".to_owned(),
            subtasks: Some(vec!["a".to_owned(), "b".to_owned()]),
        },
    )
    .await
    .unwrap();
    assert_eq!(task.id, "t1");

    let error = tareas::create_task(
        &fake,
        &TaskInput {
            title: "algo".to_owned(),
            description: "algo".to_owned(),
            ..TaskInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "create_task: respuesta sin tarea");

    let vacio = Fake::texto(&[]);
    let error = tareas::create_task(
        &vacio,
        &TaskInput {
            title: "  ".to_owned(),
            description: "algo".to_owned(),
            ..TaskInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "la tarea necesita un título");
    let error = tareas::create_task(
        &vacio,
        &TaskInput {
            title: "algo".to_owned(),
            description: "  ".to_owned(),
            ..TaskInput::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "la tarea necesita una descripción");
    assert!(vacio.calls().is_empty());

    assert_llamadas(
        &fake.calls(),
        &[
            (
                "create_task",
                json!({
                    "title": "Portar",
                    "description": "Desde la app",
                    "priority": "high",
                    "status": "pending",
                    "due_date": "2026-12-01",
                    "start_date": "2026-11-01",
                    "goal_id": "g1",
                    "subtasks": ["a", "b"]
                }),
            ),
            (
                "create_task",
                json!({"title": "algo", "description": "algo"}),
            ),
        ],
    );
}

#[tokio::test]
async fn search_tasks_filtra_el_estado_y_conserva_la_pagina() {
    let fake = Fake::texto(&[
        r#"{"tasks": [{"id": "t1"}]}"#,
        r#"{"tasks": [{"id": "t2"}], "count": 1, "total": 40, "has_more": true, "truncated": true, "next_offset": 30}"#,
    ]);

    let tasks = tareas::search_tasks(&fake, "  login  ", Status::InProgress, 0)
        .await
        .unwrap();
    assert_eq!(tasks.items[0].id, "t1");

    let page = tareas::search_tasks(&fake, "  ", Status::Unknown("archived".to_owned()), 51)
        .await
        .unwrap();
    assert_eq!(page.items[0].id, "t2");
    let valor = serde_json::to_value(&page).unwrap();
    assert_eq!(
        (
            valor["has_more"].clone(),
            valor["truncated"].clone(),
            valor["next_offset"].clone()
        ),
        (json!(true), json!(true), json!(30))
    );

    assert_llamadas(
        &fake.calls(),
        &[
            (
                "search_tasks",
                json!({"limit": 30, "query": "login", "status": "in_progress"}),
            ),
            ("search_tasks", json!({"limit": 30})),
        ],
    );
}

#[tokio::test]
async fn avisos_y_reacciones_arman_sus_argumentos() {
    let fake = Fake::texto(&["{}", "{}"]);

    tareas::send_alert(&fake, "risk", "  cuidado  ", "t1", "")
        .await
        .unwrap();
    tareas::react(&fake, "m1", "👍").await.unwrap();

    let error = tareas::send_alert(&fake, "risk", "   ", "", "")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "el aviso está vacío");
    let error = tareas::react(&fake, "", "👍").await.unwrap_err();
    assert_eq!(error.to_string(), "reacción incompleta");

    assert_llamadas(
        &fake.calls(),
        &[
            (
                "send_alert",
                json!({"type": "risk", "message": "cuidado", "target_team_id": "t1"}),
            ),
            (
                "react_to_chat_message",
                json!({"message_id": "m1", "emoji": "👍"}),
            ),
        ],
    );
}

#[tokio::test]
async fn update_context_publica_solo_campos_validos() {
    let fake = Fake::texto(&["{}", "{}"]);

    tareas::update_context(&fake, "  foco  ", "blocked", "  nota  ")
        .await
        .unwrap();
    tareas::update_context(&fake, "", " on_track ", "")
        .await
        .unwrap();

    // Un ánimo fuera de la lista es un error claro incluso sin foco ni notas:
    // el contrato cambió con el issue #97 (antes se descartaba en silencio).
    let error = tareas::update_context(&fake, "foco", "raro", "")
        .await
        .unwrap_err();
    assert!(matches!(&error, OrgError::InvalidInput(_)), "{error}");
    assert_eq!(
        error.to_string(),
        "ánimo desconocido: \"raro\" (use on_track, at_risk o blocked)"
    );

    let error = tareas::update_context(&fake, "  ", "", "  ")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "no hay nada que actualizar");

    assert_llamadas(
        &fake.calls(),
        &[
            (
                "update_my_context",
                json!({"current_focus": "foco", "notes": "nota", "mood_signal": "blocked"}),
            ),
            ("update_my_context", json!({"mood_signal": "on_track"})),
        ],
    );
}
