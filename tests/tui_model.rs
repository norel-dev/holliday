//! What the events of a run say of it, as the watch model
//! reads them.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use holliday::{
    core::{
        action::ContinueActionType,
        decision::{
            Decision,
            DecisionType,
            Identified,
            RecordedDecisionType,
        },
        log::LogEntry,
        outcome::{
            ActionResult,
            Conclusion,
            Outcome,
            OutcomeStatus,
        },
        task::Participant,
        tool::ToolValue,
    },
    tools::shell::{
        ShellProgress,
        ShellTool,
        ShellToolInput,
        ShellToolOutput,
    },
    tui::{
        ActionStatus,
        Event,
        EventKind,
        Run,
        TaskId,
        ToolDisplay,
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

struct Script {
    run:     Run,
    start:   Instant,
    seconds: u64,
}

impl Script {
    fn new(controllers: &[(&str, bool)]) -> Self {
        let controllers = controllers
            .iter()
            .map(|(name, standing)| {
                if *standing {
                    Participant::standing(name)
                } else {
                    Participant::on_call(name)
                }
            })
            .collect();
        // The shell is shown as the TUI shows a shell.
        let displays = HashMap::from([(
            String::from("shell"),
            Arc::new(ShellTool::new("/"))
                as Arc<dyn ToolDisplay>,
        )]);
        Script {
            run:     Run::new(controllers, displays),
            start:   Instant::now(),
            seconds: 0,
        }
    }

    /// Applies `kind` a second after the last event.
    fn then(
        &mut self,
        kind: EventKind,
    ) -> &mut Self {
        self.seconds += 1;
        self.run.apply(Event {
            at: self.start
                + Duration::from_secs(self.seconds),
            kind,
        });
        self
    }
}

fn started(
    task: u64,
    name: &str,
    parent: Option<u64>,
    action: Option<Uuid>,
) -> EventKind {
    EventKind::TaskStarted {
        task: TaskId(task),
        name: name.to_string(),
        parent: parent.map(TaskId),
        action,
    }
}

fn decision(
    task: u64,
    controller: &str,
    data: RecordedDecisionType,
    metadata: Value,
) -> EventKind {
    EventKind::Logged {
        task:  TaskId(task),
        entry: Box::new(LogEntry::Decision(Decision {
            controller: controller.to_string(),
            decision_type: Identified {
                id: Uuid::new_v4(),
                data,
                reasoning: String::from("because"),
            },
            invocation: None,
            metadata,
        })),
    }
}

fn go(
    actions: Vec<(Uuid, ContinueActionType)>
) -> RecordedDecisionType {
    DecisionType::Continue {
        sequential: false,
        actions:    actions
            .into_iter()
            .map(|(id, data)| {
                Identified {
                    id,
                    data,
                    reasoning: String::new(),
                }
            })
            .collect(),
    }
}

fn shell(command: &str) -> ContinueActionType {
    ContinueActionType::Tool {
        tool:  String::from("shell"),
        input: ToolValue::new(ShellToolInput {
            command:              command.to_string(),
            timeout_secs:         None,
            fail_on_nonzero_exit: false,
        }),
    }
}

fn outcome(
    task: u64,
    action: Uuid,
    status: OutcomeStatus,
) -> EventKind {
    EventKind::Logged {
        task:  TaskId(task),
        entry: Box::new(LogEntry::Outcome(Outcome {
            action_id: action,
            status,
        })),
    }
}

#[test]
fn progress_builds_up_and_the_conclusion_settles_the_action()
 {
    let mut script = Script::new(&[("engineer", true)]);
    let id = Uuid::new_v4();
    script
        .then(started(0, "feature", None, None))
        .then(decision(
            0,
            "engineer",
            go(vec![(id, shell("cargo test"))]),
            json!(null),
        ))
        .then(outcome(
            0,
            id,
            OutcomeStatus::Progressing {
                progress: Some(ToolValue::new(
                    ShellProgress {
                        output: String::from(
                            "running 2 tests\n",
                        ),
                    },
                )),
            },
        ))
        .then(outcome(
            0,
            id,
            OutcomeStatus::Progressing {
                progress: Some(ToolValue::new(
                    ShellProgress {
                        output: String::from(
                            "test a ... ok\n",
                        ),
                    },
                )),
            },
        ));
    assert_eq!(
        script.run.action(id).unwrap().progress,
        "running 2 tests\ntest a ... ok\n"
    );

    script.then(outcome(
        0,
        id,
        OutcomeStatus::Done(Conclusion::Finished {
            result: ActionResult::Tool(ToolValue::new(
                ShellToolOutput {
                    exit_code:     Some(0),
                    output:        String::new(),
                    truncated:     false,
                    session_ended: false,
                },
            )),
        }),
    ));
    let action = script.run.action(id).unwrap();
    let ActionStatus::Finished(ActionResult::Tool(output)) =
        &action.status
    else {
        panic!(
            "the shell should have finished: {:?}",
            action.status
        );
    };
    assert_eq!(
        output.get::<ShellToolOutput>().unwrap().exit_code,
        Some(0)
    );
    assert!(action.ended_at.is_some());
    assert_eq!(script.run.running().count(), 0);
}
