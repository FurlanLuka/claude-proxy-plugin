use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

/// One unit of work in the queue, started only once nothing it waits for is still queued or running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    pub key: String,
    pub waits_for: Vec<String>,
}

/// The single thread that owns the state. Workers only ever see the job `prepare` built, and every
/// result comes back here, so state changes and saves never race.
pub trait Owner<J, R> {
    fn prepare(&mut self, key: &str) -> J;
    fn finish(&mut self, key: &str, result: R);
    /// The worker panicked; `finish` is not called for this key.
    fn crashed(&mut self, key: &str, message: String);
    fn progress(&mut self, active: &[String], queued: &[String], done: usize, total: usize);
    /// Checked before each new item starts: true stops the queue, letting running items finish.
    fn should_stop(&self) -> bool {
        false
    }
    /// How many items may run at once right now; `configured` unless the owner knows better.
    fn limit(&self, configured: usize) -> usize {
        configured
    }
}

/// Finds how many calls an account can take at once: a few more after every clean round, half as
/// many the moment the service says "slow down".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pace {
    current: usize,
    max: usize,
    throttled: u64,
    clean: usize,
}

impl Pace {
    /// How many more calls to allow after a round with no push-back.
    const STEP: usize = 2;

    pub fn new(start: usize, max: usize) -> Self {
        let start = start.max(1);

        Self { current: start, max: max.max(start), throttled: 0, clean: 0 }
    }

    pub fn limit(&self) -> usize {
        self.current
    }

    /// Called as each call finishes, with the service's running count of "slow down" answers.
    /// Returns the new limit when it changed.
    pub fn finished(&mut self, throttled_so_far: u64) -> Option<usize> {
        let before = self.current;

        if throttled_so_far > self.throttled {
            self.throttled = throttled_so_far;
            self.current = (self.current / 2).max(1);
            self.clean = 0;
        } else {
            self.clean += 1;

            if self.clean >= self.current {
                self.current = (self.current + Self::STEP).min(self.max);
                self.clean = 0;
            }
        }

        (self.current != before).then_some(self.current)
    }
}

/// Runs `items` in order on at most `workers` threads. An item waiting on something that is no
/// longer queued or running starts as soon as a slot frees; if every queued item waits on another
/// queued item (a cycle), the first one starts anyway rather than stalling.
pub fn run<J, R, O, W>(items: Vec<QueueItem>, workers: usize, owner: &mut O, work: &W)
where
    J: Send,
    R: Send,
    O: Owner<J, R>,
    W: Fn(J) -> R + Sync,
{
    let total = items.len();
    let workers = workers.max(1);
    let mut queued = items;
    let mut active: Vec<String> = Vec::new();
    let mut done = 0usize;
    let (tx, rx) = mpsc::channel::<(String, Result<R, String>)>();

    std::thread::scope(|scope| {
        owner.progress(&active, &keys(&queued), done, total);

        loop {
            while active.len() < owner.limit(workers).max(1) && !owner.should_stop() {
                let Some(position) = next_ready(&queued, &active) else { break };
                let item = queued.remove(position);
                let job = owner.prepare(&item.key);
                let tx = tx.clone();
                let key = item.key.clone();

                active.push(item.key);
                owner.progress(&active, &keys(&queued), done, total);
                scope.spawn(move || {
                    // A panic must still report back, or the owner would wait for it forever.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(job)))
                        .map_err(|panic| panic_message(&panic));
                    let _ = tx.send((key, result));
                });
            }

            if active.is_empty() {
                break;
            }

            let (key, result) = rx.recv().expect("a worker is running, so a sender is alive");
            active.retain(|k| k != &key);
            done += 1;

            match result {
                Ok(result) => owner.finish(&key, result),
                Err(message) => owner.crashed(&key, message),
            }
            owner.progress(&active, &keys(&queued), done, total);
        }
    });
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "worker panicked".into())
}

fn keys(items: &[QueueItem]) -> Vec<String> {
    items.iter().map(|i| i.key.clone()).collect()
}

fn next_ready(queued: &[QueueItem], active: &[String]) -> Option<usize> {
    if queued.is_empty() {
        return None;
    }

    let blocking: HashSet<&str> = queued
        .iter()
        .map(|i| i.key.as_str())
        .chain(active.iter().map(String::as_str))
        .collect();
    let ready = queued
        .iter()
        .position(|item| item.waits_for.iter().all(|w| w == &item.key || !blocking.contains(w.as_str())));

    match ready {
        Some(position) => Some(position),
        None if active.is_empty() => Some(0),
        None => None,
    }
}

/// Orders writes: systems first, most depended-on first, then features; a feature waits for the
/// systems it uses that are themselves queued.
pub fn order(
    keys: Vec<String>,
    is_system: impl Fn(&str) -> bool,
    dependents: impl Fn(&str) -> usize,
    uses: impl Fn(&str) -> Vec<String>,
) -> Vec<QueueItem> {
    let queued: HashSet<String> = keys.iter().cloned().collect();
    let mut sorted = keys;
    let rank: HashMap<String, (bool, std::cmp::Reverse<usize>)> = sorted
        .iter()
        .map(|k| (k.clone(), (!is_system(k), std::cmp::Reverse(dependents(k)))))
        .collect();
    sorted.sort_by(|a, b| rank[a].cmp(&rank[b]).then_with(|| a.cmp(b)));

    sorted
        .into_iter()
        .map(|key| {
            let waits_for = if is_system(&key) {
                Vec::new()
            } else {
                uses(&key).into_iter().filter(|u| queued.contains(u) && is_system(u)).collect()
            };

            QueueItem { key, waits_for }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pace_climbs_while_clean_and_halves_when_told_to_slow_down() {
        let mut pace = Pace::new(4, 10);

        // A full clean round of four raises the limit by two.
        assert_eq!((0..4).filter_map(|_| pace.finished(0)).collect::<Vec<_>>(), vec![6]);
        assert_eq!((0..6).filter_map(|_| pace.finished(0)).collect::<Vec<_>>(), vec![8]);
        assert_eq!((0..8).filter_map(|_| pace.finished(0)).collect::<Vec<_>>(), vec![10]);
        // Never past the ceiling.
        assert_eq!((0..10).filter_map(|_| pace.finished(0)).count(), 0);
        // One "slow down" halves it; the same count seen again is old news.
        assert_eq!(pace.finished(1), Some(5));
        assert_eq!(pace.finished(1), None);
        assert_eq!(Pace::new(1, 1).finished(3), None);
    }
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct Log {
        started: Vec<String>,
        finished: Vec<String>,
        max_active: usize,
    }

    impl Owner<String, String> for Log {
        fn prepare(&mut self, key: &str) -> String {
            self.started.push(key.to_string());
            key.to_string()
        }

        fn finish(&mut self, key: &str, result: String) {
            assert_eq!(result, format!("did {key}"));
            self.finished.push(key.to_string());
        }

        fn crashed(&mut self, key: &str, message: String) {
            self.finished.push(format!("{key} crashed: {message}"));
        }

        fn progress(&mut self, active: &[String], _queued: &[String], _done: usize, _total: usize) {
            self.max_active = self.max_active.max(active.len());
        }

        fn should_stop(&self) -> bool {
            self.finished.iter().any(|f| f == "stop")
        }
    }

    fn item(key: &str, waits: &[&str]) -> QueueItem {
        QueueItem { key: key.into(), waits_for: waits.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn respects_worker_cap_and_runs_everything() {
        let mut log = Log::default();
        let items = (0..7).map(|i| item(&format!("k{i}"), &[])).collect();

        run(items, 3, &mut log, &|job: String| {
            std::thread::sleep(Duration::from_millis(10));
            format!("did {job}")
        });

        assert_eq!(log.finished.len(), 7);
        assert_eq!(log.max_active, 3);
    }

    #[test]
    fn a_feature_waits_for_its_system() {
        let order_seen = Arc::new(Mutex::new(Vec::new()));
        let seen = order_seen.clone();
        let mut log = Log::default();

        run(vec![item("feature", &["system"]), item("system", &[])], 3, &mut log, &move |job: String| {
            if job == "system" {
                std::thread::sleep(Duration::from_millis(30));
            }
            seen.lock().unwrap().push(job.clone());
            format!("did {job}")
        });

        assert_eq!(log.started, vec!["system", "feature"]);
        assert_eq!(*order_seen.lock().unwrap(), vec!["system", "feature"]);
    }

    #[test]
    fn a_panicking_worker_is_reported_not_waited_on() {
        let mut log = Log::default();

        run(vec![item("boom", &[]), item("fine", &[])], 2, &mut log, &|job: String| {
            if job == "boom" {
                panic!("bad input");
            }
            format!("did {job}")
        });

        assert!(log.finished.contains(&"boom crashed: bad input".to_string()));
        assert!(log.finished.contains(&"fine".to_string()));
    }

    #[test]
    fn stopping_leaves_the_rest_queued() {
        let mut log = Log::default();

        run(vec![item("stop", &[]), item("a", &[]), item("b", &[])], 1, &mut log, &|job: String| format!("did {job}"));

        assert_eq!(log.finished, vec!["stop"]);
    }

    #[test]
    fn cycles_do_not_stall() {
        let mut log = Log::default();

        run(vec![item("a", &["b"]), item("b", &["a"])], 2, &mut log, &|job: String| format!("did {job}"));

        assert_eq!(log.finished.len(), 2);
    }

    #[test]
    fn order_puts_busy_systems_first_and_features_wait() {
        let systems = ["mail", "db"];
        let items = order(
            vec!["reminders".into(), "mail".into(), "db".into()],
            |k| systems.contains(&k),
            |k| if k == "db" { 5 } else { 1 },
            |k| if k == "reminders" { vec!["mail".into(), "export".into()] } else { vec![] },
        );

        assert_eq!(items, vec![item("db", &[]), item("mail", &[]), item("reminders", &["mail"])]);
    }
}
