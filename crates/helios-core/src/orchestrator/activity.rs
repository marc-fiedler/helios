//! Which models are awake and which just failed. Waking an endpoint costs minutes and money, so
//! selection reuses what answered recently and only one sleeping model is woken at a time.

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
}

impl Health {
    fn failing(&self) -> bool {
        self.failed.is_some_and(|at| Utc::now() - at < AVOID_FOR)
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
    /// Start with what an earlier process recorded.
    pub fn with_history(last_used: impl IntoIterator<Item = (Uuid, DateTime<Utc>)>) -> Self {
        let health = last_used.into_iter().map(|(id, at)| (id, Health { used: Some(at), failed: None })).collect();
        Self { health: Mutex::new(health), wake: Arc::default() }
    }

    fn get(&self, id: Uuid) -> Health {
        self.health.lock().unwrap_or_else(|e| e.into_inner()).get(&id).copied().unwrap_or_default()
    }

    fn update(&self, id: Uuid, change: impl FnOnce(&mut Health)) {
        change(self.health.lock().unwrap_or_else(|e| e.into_inner()).entry(id).or_default());
    }

    pub fn answered(&self, id: Uuid) {
        self.update(id, |h| *h = Health { used: Some(Utc::now()), failed: None });
    }

    pub fn failed(&self, id: Uuid) {
        self.update(id, |h| h.failed = Some(Utc::now()));
    }

    /// Answered a short while ago and has not failed since.
    pub fn is_warm(&self, id: Uuid) -> bool {
        let health = self.get(id);
        !health.failing() && health.used.is_some_and(|at| Utc::now() - at < WARM_FOR)
    }

    pub fn was_used(&self, id: Uuid) -> bool {
        self.get(id).used.is_some()
    }

    /// Order of preference, smallest first: not failing, then `preferred`, then the most recently
    /// used. Never used models are equal and keep their order under a stable sort.
    pub fn rank(&self, id: Uuid, preferred: Uuid) -> impl Ord + use<> {
        let health = self.get(id);
        (health.failing(), id != preferred, std::cmp::Reverse(health.used))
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

    #[test]
    fn preferred_then_recently_used_then_unused_and_failing_ones_last() {
        let [a, b, c, d] = std::array::from_fn(|_| Uuid::new_v4());
        let hour_ago = Utc::now() - TimeDelta::hours(1);
        let activity = ModelActivity::with_history([(c, hour_ago)]);
        assert_eq!(order(&activity, &[a, b, c, d], d), [d, c, a, b]);

        activity.answered(b);
        assert_eq!(order(&activity, &[a, b, c, d], d), [d, b, c, a]);
        assert!(activity.is_warm(b) && !activity.is_warm(c) && !activity.is_warm(a));

        // The same model again and again: nothing takes turns.
        activity.answered(b);
        assert_eq!(order(&activity, &[a, b], a), [a, b]);

        activity.failed(d);
        activity.failed(b);
        assert_eq!(order(&activity, &[a, b, c, d], d), [c, a, d, b]);
        assert!(!activity.is_warm(b));
        activity.answered(b);
        assert!(activity.is_warm(b));
    }
}
