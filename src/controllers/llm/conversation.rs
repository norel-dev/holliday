//! The conversation with a model about a task: what it was
//! told, is owed and can refer to.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Told, translate};
use crate::{
    controllers::json::JsonTools,
    core::{
        decision::{
            DecisionType,
            Identified,
            RecordedDecisionType,
        },
        log::LogEntry,
        outcome::OutcomeStatus,
        task::Task,
    },
    serial::log::LogEncoder,
};

/// The conversation with a model about a task, and where it
/// stands. Its messages are `M`s, in the format of the
/// model's provider, and are only kept here, never read.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversation<M> {
    /// Tells this conversation apart from others of the
    /// same task. Kept with the memory, so that it is the
    /// same across decisions.
    pub id:              Uuid,
    /// The messages so far. Only ever added to, as a model
    /// may not take a conversation that was changed behind
    /// it.
    pub(super) messages: Vec<M>,
    /// How many entries of the task's log the model has
    /// been told of.
    told:                usize,
    /// The ids of the calls of the model's last reply,
    /// which are owed results once the runner has recorded
    /// the decision it made.
    pub(super) calls:    Vec<String>,
    /// The calls of the model's last reply with the
    /// actions the runner recorded them as, which are
    /// answered when the model is next told where the task
    /// stands: with how each action ended, if it is done
    /// by then.
    owed:                Vec<translate::Owed>,
    /// The ids of the decisions the model made, which are
    /// no news to it.
    decisions:           HashSet<Uuid>,
    /// The actions the model started that are not done, as
    /// far as it has been told.
    pub(super) running:  HashSet<Uuid>,
    /// Every action in the log the model has been told of:
    /// those it can cancel or wait on.
    pub(super) known:    HashSet<Uuid>,
}

impl<M> Default for Conversation<M> {
    fn default() -> Self {
        Conversation {
            id:        Uuid::new_v4(),
            messages:  Vec::new(),
            told:      0,
            calls:     Vec::new(),
            owed:      Vec::new(),
            decisions: HashSet::new(),
            running:   HashSet::new(),
            known:     HashSet::new(),
        }
    }
}

impl<M> Conversation<M> {
    /// What to tell the model of where the task stands now,
    /// which it counts as told from here on.
    pub(super) fn catch_up(
        &mut self,
        task: &Task,
        tools: &JsonTools,
    ) -> Result<Vec<Told>, String> {
        let log = LogEncoder::new(tools, &task.log.entries);
        let entries = &task.log.entries;
        let unseen =
            &entries[self.told.min(entries.len())..];
        for entry in unseen {
            self.known.extend(entry.started());
            if let LogEntry::Outcome(outcome) = entry
                && matches!(
                    outcome.status,
                    OutcomeStatus::Done(_)
                )
            {
                self.running.remove(&outcome.action_id);
            }
        }

        let (mut told, answered) = translate::results(
            &std::mem::take(&mut self.owed),
            unseen,
            &log,
        );
        if self.messages.is_empty() {
            told.push(Told::Text(translate::briefing(
                task, &log,
            )?));
        } else if let Some(news) = translate::news(
            unseen,
            &self.decisions,
            &answered,
            &log,
        )? {
            told.push(Told::Text(news));
        } else if told.is_empty() {
            told.push(Told::Text(String::from(
                "Nothing has happened on the task since your last decision.",
            )));
        }
        self.told = entries.len();
        Ok(told)
    }

    pub(super) fn say(
        &mut self,
        messages: Vec<M>,
    ) {
        self.messages.extend(messages);
    }

    /// Takes in the ids the runner gave the model's last
    /// decision and its actions, which its calls are
    /// answered with.
    pub(crate) fn recorded(
        &mut self,
        decision: &Identified<RecordedDecisionType>,
    ) {
        self.owed = translate::owed(
            &std::mem::take(&mut self.calls),
            decision,
        );
        self.decisions.insert(decision.id);
        if let DecisionType::Continue {
            actions,
            ..
        } = &decision.data
        {
            self.running.extend(
                actions.iter().map(|action| action.id),
            );
        }
    }
}
