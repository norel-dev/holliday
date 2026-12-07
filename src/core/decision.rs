//! What controllers decide, and decisions as the runner
//! records them.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::core::action::{
    ContinueActionType,
    EndActionType,
};

/// Something a controller decides on, and why.
///
/// It has no id: the runner gives it one when it records
/// the decision (see [`Identified`]), so that no controller
/// can give two actions the same id, or one the id of
/// another. One written with an `id` is refused.
///
/// ```compile_fail
/// let _ = holliday::core::decision::Reasoned { id: uuid::Uuid::new_v4(), data: (), reasoning: String::new() };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reasoned<A> {
    pub data:      A,
    pub reasoning: String,
}

impl<A> Reasoned<A> {
    /// Gives it a fresh id. Only the runner does so, as it
    /// records a decision.
    pub(crate) fn identify(self) -> Identified<A> {
        Identified {
            id:        Uuid::new_v4(),
            data:      self.data,
            reasoning: self.reasoning,
        }
    }
}

/// Something a controller decided on, as the runner
/// recorded it: with the id the runner gave it, which
/// outcomes, cancels and waits refer to it by.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identified<A> {
    pub id:        Uuid,
    pub data:      A,
    pub reasoning: String,
}

/// A decision contains **who**
/// did **what**, with a reason, as the runner recorded it.
#[derive(Debug, Clone)]
pub struct Decision {
    pub controller:    String,
    pub decision_type: Identified<RecordedDecisionType>,
    /// The invoke action the decision answers, for a
    /// controller that is not standing. `None` for a
    /// decision of a standing controller.
    pub invocation:    Option<Uuid>,
    /// What the controller had to say about the decision
    /// (`Controller::Metadata`).
    pub metadata:      Value,
}

impl Decision {
    /// The actions of the decision: none for one that ends.
    fn actions(&self) -> &[Identified<ContinueActionType>] {
        match &self.decision_type.data {
            DecisionType::Continue {
                actions,
                ..
            } => actions,
            DecisionType::End {
                ..
            } => &[],
        }
    }

    /// Whether the other controllers of a task its
    /// controller is segregated on are shown anything of
    /// it: whether it has a message.
    pub fn is_shared(&self) -> bool {
        self.actions()
            .iter()
            .any(|action| action.data.is_shared())
    }

    /// The ids of the actions of the decision that the
    /// other controllers of a task its controller is
    /// segregated on are not shown: all but its messages.
    pub fn unshared(
        &self
    ) -> impl Iterator<Item = Uuid> + '_ {
        self.actions()
            .iter()
            .filter(|action| !action.data.is_shared())
            .map(|action| action.id)
    }

    /// The decision as the other controllers of a task its
    /// controller is segregated on are shown it: its
    /// messages alone, without its reasoning
    /// or its metadata, which may tell of the rest. `None`
    /// if it has no message, as a decision that ends has
    /// none.
    pub fn shared(&self) -> Option<Decision> {
        let DecisionType::Continue {
            sequential,
            actions,
        } = &self.decision_type.data
        else {
            return None;
        };
        let messages: Vec<_> = actions
            .iter()
            .filter(|action| action.data.is_shared())
            .cloned()
            .collect();
        if messages.is_empty() {
            return None;
        }
        Some(Decision {
            controller:    self.controller.clone(),
            decision_type: Identified {
                id:        self.decision_type.id,
                data:      DecisionType::Continue {
                    sequential: *sequential,
                    actions:    messages,
                },
                reasoning: String::new(),
            },
            invocation:    self.invocation,
            metadata:      Value::Null,
        })
    }
}

/// The type of decision.
///
/// As a controller decides it, its actions are only
/// [`Reasoned`]: they have no ids, and none of them can
/// name another action of the same decision. As the runner
/// records it ([`RecordedDecisionType`]), each is
/// [`Identified`]. An action that depends on how another
/// turned out goes in a later decision.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub enum DecisionType<
    C = Reasoned<ContinueActionType>,
    E = Reasoned<EndActionType>,
> {
    /// A list of reasoned actions that do not stop the task
    Continue {
        /// Wether or not the actions run sequentially
        /// (true), or parallel (false)
        sequential: bool,
        actions:    Vec<C>,
    },
    /// An action that stops the task
    End {
        action: E,
    },
}

/// A decision as the runner recorded it: each action with
/// the id it was given.
pub type RecordedDecisionType = DecisionType<
    Identified<ContinueActionType>,
    Identified<EndActionType>,
>;
