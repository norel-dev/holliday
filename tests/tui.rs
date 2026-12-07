//! Watching a run: what the runner traces and tells its
//! observer, turned by the watch layer into events, and
//! what those events say of the run.

mod common;

use std::collections::HashSet;

use common::*;
use holliday::{
    core::{
        action::{ContinueActionType, EndActionType},
        task::Participant,
    },
    tui::{
        ActionStatus,
        Activity,
        DecisionBody,
        Event,
        EventKind,
        ItemKind,
        Phase,
        Run,
        TaskEnd,
        WatchLayer,
    },
};
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;
use tracing_subscriber::{Layer, layer::SubscriberExt};

/// Everything the layer sent.
fn received(
    events: &mut UnboundedReceiver<Event>
) -> Vec<Event> {
    let mut received = Vec::new();
    while let Ok(event) = events.try_recv() {
        received.push(event);
    }
    received
}

#[tokio::test]
async fn a_run_is_told_as_it_was_traced_subtasks_and_decisions_included()
 {
    let (layer, mut events) = WatchLayer::new();
    let layer_observer = layer.observer();
    let subscriber = tracing_subscriber::registry()
        .with(layer.with_filter(WatchLayer::filter()));
    let _watched =
        tracing::subscriber::set_default(subscriber);

    let (main, _) = scripted(|step, task, _| {
        Ok(match (task.name.as_str(), step) {
            ("test", 1) => {
                go(vec![
                    tool_action(
                        "echo",
                        json!({ "command": "cargo test" }),
                    ),
                    reasoned(start_under(
                        "review",
                        settings(&["echo"]),
                        vec![Participant::standing("main")],
                    )),
                ])
            }
            ("review", 1) => {
                go(vec![tool_action(
                    "echo",
                    json!("looked"),
                )])
            }
            _ => end(),
        })
    });
    let (helper, _) = scripted(|_, _, _| Ok(end()));
    let runner = runner(
        [("main", main), ("helper", helper)],
        [("echo", erased(Echo::default()))],
    );
    let runner = std::sync::Arc::new(
        std::sync::Arc::into_inner(runner)
            .unwrap()
            .observed_by(layer_observer),
    );
    let task = with_controllers(
        vec![
            Participant::standing("main"),
            Participant::on_call("helper"),
        ],
        &["echo"],
    );
    let controllers = task.controllers.clone();

    let log = run(runner, task).await.unwrap();
    let events = received(&mut events);

    // The task that was run, then its subtask, under it,
    // started by the action that started it.
    let started: Vec<_> = events
        .iter()
        .filter_map(|event| {
            match &event.kind {
                EventKind::TaskStarted {
                    task,
                    name,
                    parent,
                    action,
                } => {
                    Some((
                        *task,
                        name.clone(),
                        *parent,
                        *action,
                    ))
                }
                _ => None,
            }
        })
        .collect();
    assert_eq!(started.len(), 2, "{events:?}");
    assert_eq!(
        (started[0].1.as_str(), started[0].2, started[0].3),
        ("test", None, None)
    );
    assert_eq!(started[1].1, "review");
    assert_eq!(started[1].2, Some(started[0].0));
    assert_eq!(
        started[1].3,
        Some(actions(decisions(&log)[0])[1].id)
    );

    // Every entry of the task's own log was told, in order.
    let logged = events
        .iter()
        .filter(
            |event| matches!(&event.kind, EventKind::Logged { task, .. } if *task == started[0].0),
        )
        .count();
    assert_eq!(logged, log.len());

    // Each decision was told while its controller was
    // deciding on its task: after it began, and before it
    // ended. The task and its subtask are decided on at the
    // same time.
    let mut deciding = HashSet::new();
    let mut told = 0;
    for event in &events {
        match &event.kind {
            EventKind::DecideStarted {
                task,
                controller,
            } => {
                assert!(
                    deciding.insert((
                        *task,
                        controller.clone()
                    ))
                )
            }
            EventKind::DecideEnded {
                task,
                controller,
            } => {
                assert!(
                    deciding.remove(&(
                        *task,
                        controller.clone()
                    ))
                )
            }
            EventKind::Logged {
                task,
                entry,
            } => {
                let holliday::core::log::LogEntry::Decision(
                    decision,
                ) = entry.as_ref()
                else {
                    continue;
                };
                let key =
                    (*task, decision.controller.clone());
                assert!(
                    deciding.contains(&key),
                    "a decision should be told while its controller is deciding: {events:?}"
                );
                told += 1;
            }
            _ => {}
        }
    }
    assert_eq!(told, 4);
    assert!(deciding.is_empty());

    // And the run, from those events, is as it went.
    let mut watched = Run::new(
        controllers,
        std::collections::HashMap::new(),
    );
    for event in events {
        watched.apply(event);
    }
    let tasks = watched.tasks();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[1].parent, Some(0));
    assert_eq!(tasks[1].end, Some(TaskEnd::Completed));
    assert!(
        tasks.iter().all(|task| task.phase == Phase::Over)
    );
    let main = |task: usize| {
        tasks[task]
            .controllers
            .iter()
            .find(|controller| controller.name == "main")
            .unwrap()
    };
    assert_eq!(main(0).activity, Activity::Completed);
    assert_eq!(main(1).activity, Activity::Completed);
    assert_eq!(main(0).decisions, 2);
    let helper = tasks[0]
        .controllers
        .iter()
        .find(|controller| controller.name == "helper")
        .unwrap();
    assert!(!helper.standing);
    assert_eq!(helper.activity, Activity::Idle);
    assert_eq!(watched.running().count(), 0);
    assert!(watched.actions().all(|(_, action)| {
        matches!(action.status, ActionStatus::Finished(_))
    }));
    let ended = watched
        .items()
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::Ended))
        .count();
    assert_eq!(
        ended, 1,
        "the subtask's end should be told"
    );
    let completions = watched
        .items()
        .iter()
        .filter(|item| {
            matches!(&item.kind, ItemKind::Decision(decision) if matches!(decision.body, DecisionBody::End { action: EndActionType::Complete, .. }))
        })
        .count();
    assert_eq!(completions, 2);
    assert!(matches!(
        watched
            .action(actions(decisions(&log)[0])[0].id)
            .map(|action| &action.action),
        Some(ContinueActionType::Tool { .. })
    ));
}
