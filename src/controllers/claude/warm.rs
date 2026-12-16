//! Keeps a conversation's prompt cache warm while it is
//! idle. Knows nothing of tasks or decisions.

use std::{
    collections::HashMap,
    fmt,
    hash::Hash,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use tokio::{task::AbortHandle, time::sleep_until};

use super::api::{self, Sent};
use crate::controllers::llm::Usage;

/// How a warmer pings: how often, for how long after the
/// request it keeps warm, and where to.
pub struct Settings {
    pub interval: Duration,
    pub max_idle: Duration,
    pub base_url: String,
    pub api_key:  String,
}

/// The warmers of many conversations, each keyed by `K`.
#[derive(Clone)]
pub struct Warmers<K> {
    inner: Arc<Mutex<Inner<K>>>,
}

struct Inner<K> {
    warming: HashMap<K, AbortHandle>,
    spent:   HashMap<K, Usage>,
}

impl<K> Default for Warmers<K> {
    fn default() -> Self {
        Warmers {
            inner: Arc::new(Mutex::new(Inner {
                warming: HashMap::new(),
                spent:   HashMap::new(),
            })),
        }
    }
}

impl<K> Warmers<K> {
    fn lock(&self) -> MutexGuard<'_, Inner<K>> {
        self.inner.lock().unwrap()
    }
}

impl<K> fmt::Debug for Warmers<K> {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        let warming = self.lock().warming.len();
        f.debug_struct("Warmers")
            .field("warming", &warming)
            .finish()
    }
}

impl<K: Eq + Hash + Clone + Send + 'static> Warmers<K> {
    /// Starts pinging `sent` for `key`, replacing any
    /// warmer it had. `sent_at` is when the request was
    /// sent, since the cache expires from then rather than
    /// from the reply.
    pub fn start(
        &self,
        key: K,
        settings: Settings,
        sent: Sent,
        sent_at: Instant,
    ) {
        let mut inner = self.lock();
        inner
            .warming
            .retain(|_, handle| !handle.is_finished());
        if let Some(replaced) = inner.warming.remove(&key) {
            replaced.abort();
        }
        let task = tokio::spawn(ping_until_idle(
            self.clone(),
            key.clone(),
            settings,
            sent,
            sent_at,
        ));
        inner.warming.insert(key, task.abort_handle());
        let Inner {
            warming,
            spent,
        } = &mut *inner;
        spent.retain(|key, _| warming.contains_key(key));
    }

    pub fn stop(
        &self,
        key: K,
    ) {
        if let Some(handle) =
            self.lock().warming.remove(&key)
        {
            handle.abort();
        }
    }

    /// The usage the pings of `key` spent since it was last
    /// taken.
    ///
    /// A ping whose reply arrives just after `stop` can
    /// still add its usage after this has run. That usage
    /// then goes to the next decision, or is dropped by
    /// `forget`. The amount is small, so it is accepted
    /// rather than held across the request.
    pub fn take_usage(
        &self,
        key: K,
    ) -> Usage {
        self.lock().spent.remove(&key).unwrap_or_default()
    }

    pub fn forget(
        &self,
        key: K,
    ) {
        let mut inner = self.lock();
        if let Some(handle) = inner.warming.remove(&key) {
            handle.abort();
        }
        inner.spent.remove(&key);
    }

    fn record(
        &self,
        key: K,
        usage: Usage,
    ) {
        *self.lock().spent.entry(key).or_default() += usage;
    }
}

/// Pings until the deadline, which is `max_idle` after the
/// request was sent, or until a ping fails.
async fn ping_until_idle<
    K: Eq + Hash + Clone + Send + 'static,
>(
    warmers: Warmers<K>,
    key: K,
    settings: Settings,
    sent: Sent,
    sent_at: Instant,
) {
    let deadline = sent_at + settings.max_idle;
    let mut next = sent_at + settings.interval;
    while next < deadline {
        sleep_until(tokio::time::Instant::from_std(next))
            .await;
        let started = Instant::now();
        next = started + settings.interval;

        match api::send_once(
            &settings.base_url,
            &settings.api_key,
            &sent.request(0),
        )
        .await
        {
            Ok(reply) => {
                if reply.usage.cache_read_input_tokens == 0
                {
                    tracing::debug!(
                        "A ping found the cache of its conversation expired"
                    );
                }
                tracing::debug!(
                    "Pinged to keep the cache warm: {:?}",
                    reply.usage
                );
                warmers.record(key.clone(), reply.usage);
            }
            Err(error) => {
                tracing::warn!(
                    "Keeping the cache warm failed, so it stops: {error}"
                );
                break;
            }
        }
    }
}
