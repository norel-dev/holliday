//! What a controller is to the rest of the crate
//! (`JsonController`): its memory and metadata go in and
//! out as JSON.

mod common;

use common::*;
use holliday::core::{
    controller::{
        ControllerError,
        DecideAgain,
        JsonController,
    },
    decision::DecisionType,
};
use serde_json::{Value, json};

#[tokio::test]
async fn memory_starts_as_the_default_and_is_handed_back() {
    let (controller, seen) = scripted(|_, _, _| Ok(end()));
    let controller: &dyn JsonController = &controller;
    let task = task(&["main"], &[]);
    let mut memory = Value::Null;

    // `Scripted` remembers how many decisions it made, and
    // says so as metadata.
    let (decision, metadata) = controller
        .decide(
            &task,
            &[],
            None,
            DecideAgain::OnOutcome,
            &mut memory,
        )
        .await
        .unwrap();
    assert!(matches!(
        decision.data,
        DecisionType::End { .. }
    ));
    assert_eq!(memory, json!(1));
    assert_eq!(metadata, json!(1));

    let (_, metadata) = controller
        .decide(
            &task,
            &[],
            None,
            DecideAgain::OnOutcome,
            &mut memory,
        )
        .await
        .unwrap();
    assert_eq!(memory, json!(2));
    assert_eq!(metadata, json!(2));
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_decision_that_fails_leaves_the_memory_as_it_was()
{
    let (controller, _) = scripted(|_, _, _| {
        Err(ControllerError::Unavailable(String::from(
            "down",
        )))
    });
    let controller: &dyn JsonController = &controller;
    let mut memory = json!(4);

    controller
        .decide(
            &task(&["main"], &[]),
            &[],
            None,
            DecideAgain::OnOutcome,
            &mut memory,
        )
        .await
        .unwrap_err();

    assert_eq!(memory, json!(4));
}
