//! Which models are awake, busy, failing and how reliable they have been. Waking an endpoint costs
//! minutes and money, so selection reuses what answered recently and only one sleeping model is
//! woken at a time.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

/// A model that answered this recently is taken to be still awake.
const WARM_FOR: TimeDelta = TimeDelta::minutes(10);
/// A model that failed is tried after all others for this long.
const AVOID_FOR: TimeDelta = TimeDelta::minutes(5);

#[derive(Default, Clone, Copy)]
struct Health {
    used: Option<DateTime<Utc>>,
    failed: Option<DateTime<Utc>>,
    /// Calls running right now.
    running: u32,
    successes: u64,
    errors: u64,
}

impl Health {
    fn failing(&self) -> bool {
        self.failed.is_some_and(|at| Utc::now() - at < AVOID_FOR)
    }

    fn warm(&self) -> bool {
        !self.failing() && self.used.is_some_and(|at| Utc::now() - at < WARM_FOR)
    }

    /// Share of successful calls in millionths. One imagined success and one imagined error put a
    /// model without a record in the middle: after reliable ones, before mostly failing ones.
    fn score(&self) -> u64 {
        (self.successes + 1) * 1_000_000 / (self.successes + self.errors + 2)
    }
}

/// What the recorded calls say about one model.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ModelHistory {
    pub model_id: Uuid,
    pub last_success: Option<DateTime<Utc>>,
    pub successes: i64,
    pub errors: i64,
}

/// A call in progress; the model is busy until this is dropped.
pub struct Running<'a> {
    activity: &'a ModelActivity,
    id: Uuid,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.activity.update(self.id, |h| h.running = h.running.saturating_sub(1));
    }
}

/// Shared by all runs of the process.
#[derive(Default)]
pub struct ModelActivity {
    health: Mutex<HashMap<Uuid, Health>>,
    /// Held while a sleeping model is woken.
    wake: Arc<tokio::sync::Mutex<()>>,
}

impl ModelActivity {
    /// Start with what earlier processes recorded.
    pub fn with_history(history: impl IntoIterator<Item = ModelHistory>) -> Self {
        let health = history
            .into_iter()
            .map(|h| {
                let known = Health {
                    used: h.last_success,
                    successes: h.successes.max(0) as u64,
                    errors: h.errors.max(0) as u64,
                    ..Health::default()
                };
                (h.model_id, known)
            })
            .collect();
        Self { health: Mutex::new(health), wake: Arc::default() }
    }

    fn get(&self, id: Uuid) -> Health {
        self.health.lock().unwrap_or_else(|e| e.into_inner()).get(&id).copied().unwrap_or_default()
    }

    fn update(&self, id: Uuid, change: impl FnOnce(&mut Health)) {
        change(self.health.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_default());
    }

    pub fn running(&self, id: Uuid) -> Running<'_> {
        self.update(id, |h| h.running += 1);
        Running { activity: self, id }
    }

    /// The model gave a sign of life.
    pub fn answered(&self, id: Uuid) {
        self.update(id, |h| {
            h.used = Some(Utc::now());
            h.failed = None;
        });
    }

    pub fn failed(&self, id: Uuid) {
        self.update(id, |h| h.failed = Some(Utc::now()));
    }

    /// Count one finished call towards the model's record.
    pub fn count(&self, id: Uuid, success: bool) {
        self.update(id, |h| if success { h.successes += 1 } else { h.errors += 1 });
    }

    /// Answered a short while ago and has not failed since.
    pub fn is_warm(&self, id: Uuid) -> bool {
        self.get(id).warm()
    }

    /// Order of preference, smallest first: not failing, then `preferred`, then the awake ones,
    /// most recently used first. The others: idle before busy, then the best success record. Equal
    /// ones keep their order under a stable sort.
    pub fn rank(&self, id: Uuid, preferred: Uuid) -> impl Ord + use<> {
        let health = self.get(id);
        let warm = health.warm();
        let asleep = (!warm).then(|| (health.running > 0, Reverse(health.score())));
        (health.failing(), id != preferred, !warm, Reverse(health.used.filter(|_| warm)), asleep)
    }

    pub async fn wake_turn(&self) -> OwnedMutexGuard<()> {
        self.wake.clone().lock_owned().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(activity: &ModelActivity, ids: &[Uuid], preferred: Uuid) -> Vec<Uuid> {
        let mut ids = ids.to_vec();
        ids.sort_by_key(|id| activity.rank(*id, preferred));
        ids
    }

    fn record(model_id: Uuid, successes: i64, errors: i64) -> ModelHistory {
        let long_ago = Utc::now() - TimeDelta::hours(1);
        ModelHistory { model_id, last_success: (successes > 0).then_some(long_ago), successes, errors }
    }

    #[test]
    fn preferred_then_awake_ones_then_idle_by_success_record() {
        let [new, good, bad, boss] = std::array::from_fn(|_| Uuid::new_v4());
        let activity = ModelActivity::with_history([record(good, 9, 1), record(bad, 1, 9)]);
        let all = [bad, new, good, boss];
        // Without a record a model stands between the reliable and the failing one.
        assert_eq!(order(&activity, &all, boss), [boss, good, new, bad]);

        // A busy model waits behind idle ones, however good its record is.
        let call = activity.running(good);
        assert_eq!(order(&activity, &all, boss), [boss, new, bad, good]);
        drop(call);
        assert_eq!(order(&activity, &all, boss), [boss, good, new, bad]);

        // An awake model is reused, busy or not.
        activity.answered(bad);
        let _call = activity.running(bad);
        assert!(activity.is_warm(bad));
        assert_eq!(order(&activity, &all, boss), [boss, bad, good, new]);

        // The record moves with the calls.
        for _ in 0..40 {
            activity.count(new, true);
        }
        assert_eq!(order(&activity, &[good, new], boss), [new, good]);

        activity.failed(boss);
        activity.failed(bad);
        assert!(!activity.is_warm(bad));
        assert_eq!(order(&activity, &all, boss), [new, good, boss, bad]);
    }
}
