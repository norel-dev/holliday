//! How logs, outcomes and decisions read and write as JSON,
//! which is how they are stored and how controllers are
//! shown them.

mod common;

use holliday::core::{
    action::EndActionType,
    decision::{Identified, Reasoned},
};
use serde_json::json;
use uuid::Uuid;

#[test]
fn what_a_controller_decides_on_has_no_id_and_what_the_runner_recorded_keeps_its_own()
 {
    let decided: Reasoned<EndActionType> =
        serde_json::from_value(json!({ "data": "Complete", "reasoning": "done" })).unwrap();
    assert_eq!(
        serde_json::to_value(decided).unwrap(),
        json!({ "data": "Complete", "reasoning": "done" })
    );
    // One written with an id is refused, rather than read
    // without it.
    let id = Uuid::new_v4();
    let error = serde_json::from_value::<Reasoned<EndActionType>>(
        json!({ "id": id, "data": "Complete", "reasoning": "done" }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("unknown field `id`"),
        "{error}"
    );

    let recorded = Identified {
        id,
        data: EndActionType::Reject,
        reasoning: String::from("no"),
    };
    let written = serde_json::to_value(recorded).unwrap();
    assert_eq!(
        written,
        json!({ "id": id, "data": "Reject", "reasoning": "no" })
    );
    let read: Identified<EndActionType> =
        serde_json::from_value(written).unwrap();
    assert_eq!(read.id, id);
}
