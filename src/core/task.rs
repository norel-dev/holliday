use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
    fmt,
};

use schemars::{
    JsonSchema,
    Schema,
    SchemaGenerator,
    json_schema,
};
use serde::{
    Deserialize,
    Deserializer,
    Serialize,
    de::{
        self,
        MapAccess,
        Visitor,
        value::MapAccessDeserializer,
    },
};

use crate::core::{
    action::{
        ContinueActionTypeKind,
        PostAction,
        PreAction,
    },
    log::{HistoryPart, Log},
};

/// A task is the unit that contains
/// all information related to what should
/// be done and what already ocurred. It
/// defines whats allowed and how to do things.
///
/// Everything starts from a task.
///
/// It is built by whoever knows the types of the tools its
/// pre and post actions run (the config, or a controller
/// that defines a subtask), so it is read from no format
/// of its own.
#[derive(Clone)]
pub struct Task {
    /// The name of the task, which its controllers are
    /// told.
    pub name:        String,
    /// What the task is for, which its controllers are
    /// told.
    pub goal:        String,
    /// What is already on the task's log as it starts,
    /// such as the log an earlier run printed.
    pub log:         Log,
    /// What the task may do.
    pub settings:    TaskSettings,
    /// The controllers that take part in the task. The
    /// standing ones decide on it from the start until
    /// each has ended it; the others decide only
    /// when invoked, once per invocation.
    pub controllers: Vec<Participant>,
    /// Actions run before the controllers are first asked
    /// to decide, in order and one at a time. They are the
    /// same on every run of the task.
    pub pre:         Vec<PreAction>,
    /// Actions run once the controllers are done with the
    /// task, in order and one at a time. Each runs however
    /// the task ended, unless it says which endings it
    /// runs at.
    pub post:        Vec<PostAction>,
}

#[derive(
    Clone, Serialize, Deserialize, Debug, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct TaskSettings {
    /// Whether the task can start subtasks.
    pub is_forkable:              bool,
    /// The parts of the log of the task that starts it
    /// that it starts out with, as a subtask. Its log
    /// starts empty if there are none.
    pub inherit_history:          BTreeSet<HistoryPart>,
    /// The kinds of action its controllers may take,
    /// besides ending it. Its pre and post actions are
    /// held to them too.
    pub continue_actions_allowed:
        HashSet<ContinueActionTypeKind>,
    /// The tools the task may run, by the names they are
    /// registered under.
    pub tools_allowed:            HashSet<String>,
    /// Whether a subtask's whole log goes back to the task
    /// that started it, as its result or with its failure.
    /// If not, only the decisions that ended the subtask
    /// do, each with its controller and its reasoning.
    #[serde(default = "returns_log")]
    pub return_log:               bool,
}

fn returns_log() -> bool { true }

/// A controller that takes part in a task, by the name it
/// is set up under.
///
/// In a config it is either its name alone, for a standing
/// controller that is not segregated, or a table: `{ name =
/// "reviewer", standing = false }`. A key the table does
/// not have is refused, so that a misspelt `standing`
/// is not left out without a word.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Participant {
    pub name:       String,
    /// Whether it decides on the task from the start until
    /// it ends it (true), or only when another controller
    /// invokes it (false).
    pub standing:   bool,
    /// Whether the task's other controllers are shown only
    /// its messages (true), or all it does (false). See
    /// [`Task::seen_by`].
    #[serde(skip_serializing_if = "is_false")]
    pub segregated: bool,
}

impl Participant {
    /// A controller that decides on the task from the
    /// start.
    pub fn standing(name: &str) -> Self {
        Participant {
            name:       name.to_string(),
            standing:   true,
            segregated: false,
        }
    }

    /// A controller that decides on the task only when
    /// invoked.
    pub fn on_call(name: &str) -> Self {
        Participant {
            name:       name.to_string(),
            standing:   false,
            segregated: false,
        }
    }
}

fn is_false(value: &bool) -> bool { !value }

/// A participant written out as a table.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ParticipantTable {
    /// The name the controller is set up under, in
    /// `[controllers]`.
    name:       String,
    /// Whether it decides on the task from the start until
    /// it ends it (true), or only when another controller
    /// invokes it (false).
    #[serde(default = "is_standing")]
    standing:   bool,
    /// Whether the task's other controllers are shown only
    /// its messages (true), or all it does (false).
    /// Segregated, it keeps from them its other actions
    /// and their outcomes, the reasoning of its decisions,
    /// and the decisions that end its part or answer an
    /// invocation. It is shown theirs as usual.
    #[serde(default)]
    segregated: bool,
}

impl JsonSchema for Participant {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Participant")
    }

    fn json_schema(
        generator: &mut SchemaGenerator
    ) -> Schema {
        json_schema!({
            "description": "A controller that takes part in the task: its name alone, for one that is standing \
                            and not segregated, or a table that says whether it stands and whether it is \
                            segregated.",
            "anyOf": [
                {
                    "type": "string",
                    "description": "The name of a standing controller, as it is set up in `[controllers]`."
                },
                ParticipantTable::json_schema(generator)
            ]
        })
    }
}

fn is_standing() -> bool { true }

impl<'de> Deserialize<'de> for Participant {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D
    ) -> Result<Self, D::Error> {
        struct ParticipantVisitor;

        impl<'de> Visitor<'de> for ParticipantVisitor {
            type Value = Participant;

            fn expecting(
                &self,
                f: &mut fmt::Formatter,
            ) -> fmt::Result {
                f.write_str(
                    "a controller's name, or a table with its `name` and whether it is `standing`",
                )
            }

            fn visit_str<E: de::Error>(
                self,
                name: &str,
            ) -> Result<Participant, E> {
                Ok(Participant::standing(name))
            }

            fn visit_map<M: MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Participant, M::Error> {
                let ParticipantTable {
                    name,
                    standing,
                    segregated,
                } = ParticipantTable::deserialize(
                    MapAccessDeserializer::new(map),
                )?;
                Ok(Participant {
                    name,
                    standing,
                    segregated,
                })
            }
        }

        deserializer.deserialize_any(ParticipantVisitor)
    }
}

/// The task object contains functions that define
/// how a task is run
impl Task {
    /// The controller `name`, if it takes part in the task.
    pub fn participant(
        &self,
        name: &str,
    ) -> Option<&Participant> {
        self.controllers
            .iter()
            .find(|participant| participant.name == name)
    }

    /// The controllers that decide on the task from the
    /// start, in order.
    pub fn standing(&self) -> impl Iterator<Item = &str> {
        self.controllers
            .iter()
            .filter(|participant| participant.standing)
            .map(|participant| participant.name.as_str())
    }

    /// The controllers that decide on the task only when
    /// invoked, in order.
    pub fn on_call(&self) -> impl Iterator<Item = &str> {
        self.controllers
            .iter()
            .filter(|participant| !participant.standing)
            .map(|participant| participant.name.as_str())
    }

    /// The controllers whose actions the task's other
    /// controllers are shown only the messages of, in
    /// order.
    pub fn segregated(&self) -> impl Iterator<Item = &str> {
        self.controllers
            .iter()
            .filter(|participant| participant.segregated)
            .map(|participant| participant.name.as_str())
    }

    /// The task as the controller `name` is shown it when
    /// it decides on it: its log without what the task's
    /// segregated controllers other than `name` keep from
    /// it. Of each decision of theirs it is shown only the
    /// messages, without the decision's reasoning or
    /// metadata, and nothing of a decision without one,
    /// such as one that ends their part or answers an
    /// invocation; nor the outcomes of their other actions.
    /// It is shown all of its own, segregated or not, and
    /// everything else in the log as it is. The log is held
    /// to the controllers segregated on this task, whatever
    /// task an entry was first logged on.
    pub fn seen_by(
        &self,
        name: &str,
    ) -> Task {
        let segregated: HashSet<&str> = self
            .segregated()
            .filter(|segregated| *segregated != name)
            .collect();
        Task {
            name:        self.name.clone(),
            goal:        self.goal.clone(),
            log:         self.log.without(&segregated),
            settings:    self.settings.clone(),
            controllers: self.controllers.clone(),
            pre:         self.pre.clone(),
            post:        self.post.clone(),
        }
    }

    /// Creates a new task from the TaskRequest object
    /// based on the existing task (i.e a "subtask" or
    /// "fork").
    ///
    /// The new task has no pre or post actions: those of
    /// this task are its own. It starts out with the parts
    /// of this task's log that its settings
    /// say it inherits.
    ///
    /// `controllers` are the controllers that take part in
    /// it. Left out, they are this task's, standing and
    /// segregated as they are here.
    ///
    /// A subtask is allowed at most what this task is: no
    /// tool, no kind of action and no controller that this
    /// task does not have. Which of its controllers stand
    /// is its own. As each subtask is held to the task that
    /// started it, the limit holds all the way down.
    pub fn new_task(
        &self,
        name: &str,
        goal: &str,
        settings: &TaskSettings,
        controllers: Option<&[Participant]>,
    ) -> Result<Task, String> {
        let tools = beyond(
            &settings.tools_allowed,
            &self.settings.tools_allowed,
        );
        if !tools.is_empty() {
            return Err(format!(
                "Subtask {name:?} may only use tools that task {:?} allows, not {}.",
                self.name,
                tools.join(", ")
            ));
        }
        let actions = beyond(
            &settings.continue_actions_allowed,
            &self.settings.continue_actions_allowed,
        );
        if !actions.is_empty() {
            return Err(format!(
                "Subtask {name:?} may only take the kinds of action that task {:?} allows, not {}.",
                self.name,
                actions.join(", ")
            ));
        }
        if let Some(controllers) = controllers {
            let mut strangers: Vec<String> = controllers
                .iter()
                .filter(|asked| {
                    self.participant(&asked.name).is_none()
                })
                .map(|asked| format!("{:?}", asked.name))
                .collect();
            strangers.sort();
            strangers.dedup();
            if !strangers.is_empty() {
                return Err(format!(
                    "Subtask {name:?} may only be decided on by controllers that task {:?} has, not {}.",
                    self.name,
                    strangers.join(", ")
                ));
            }
        }
        if self.settings.is_forkable {
            Ok(Task {
                name:        String::from(name),
                goal:        String::from(goal),
                log:         self
                    .log
                    .only(&settings.inherit_history),
                settings:    settings.clone(),
                controllers: controllers.map_or_else(
                    || self.controllers.clone(),
                    <[Participant]>::to_vec,
                ),
                pre:         Vec::new(),
                post:        Vec::new(),
            })
        } else {
            Err(format!(
                "Task {:?} is not forkable, so it cannot start subtask {name:?}.",
                self.name
            ))
        }
    }
}

/// What `asked` has that `allowed` does not, written out
/// and in order, so that the error is the same from one run
/// to the next.
fn beyond<T: Eq + std::hash::Hash + std::fmt::Debug>(
    asked: &HashSet<T>,
    allowed: &HashSet<T>,
) -> Vec<String> {
    let mut beyond: Vec<String> = asked
        .difference(allowed)
        .map(|item| format!("{item:?}"))
        .collect();
    beyond.sort();
    beyond
}
