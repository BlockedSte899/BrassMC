use super::*;
use chrono::{Local, TimeZone, Timelike};
use std::collections::HashSet;

fn due_minute() -> chrono::DateTime<Local> {
    Local.with_ymd_and_hms(2024, 6, 15, 12, 34, 0).unwrap()
}

fn image(f: &Fixture) -> BTreeMap<PathBuf, (Object, Option<Vec<u8>>)> {
    // Synthetic fixture only; compare all server/retention/backup data and journals.
    let base = f.base.path();
    crate::services::server::worlds::tree(base)
        .unwrap()
        .into_iter()
        .filter(|path| path != base)
        .map(|path| {
            let meta = fs::symlink_metadata(&path).unwrap();
            let bytes = meta.is_file().then(|| fs::read(&path).unwrap());
            (
                path.strip_prefix(base).unwrap().to_owned(),
                (Object::from(&meta), bytes),
            )
        })
        .collect()
}

struct Scheduled {
    core: Arc<CoreState>,
    probe: Arc<Probe>,
    sink: SharedSink,
    events: tokio::sync::mpsc::UnboundedReceiver<crate::services::events::SinkEvent>,
    fired: HashSet<String>,
}

impl Scheduled {
    fn new(fixture: &Fixture, remove_at_lookup: Option<PathBuf>) -> Self {
        let (core, probe) = fixture_core(fixture, remove_at_lookup);
        let (sink, events) = ChannelSink::channel();
        Self {
            core,
            probe,
            sink: Arc::new(sink),
            events,
            fired: HashSet::new(),
        }
    }

    async fn tick(&mut self, now: &chrono::DateTime<Local>) {
        app_core::scheduler_tick(self.core.clone(), &self.sink, now, &mut self.fired)
            .await
            .unwrap();
        assert!(self.core.process.running.lock().await.is_empty());
        assert!(!self.core.process.has_operations());
        assert!(self.events.try_recv().is_err());
        drop(root(&self.probe.base));
    }

    async fn assert_due(&mut self, now: &chrono::DateTime<Local>, rule: usize, end: End<'_>) {
        self.tick(now).await;
        let expected = format!("{SLOT}:{rule}:{}", now.hour() * 60 + now.minute());
        assert_eq!(self.fired, HashSet::from([expected]));
        let steps = std::mem::take(&mut *self.probe.steps.lock().unwrap());
        assert_steps(&steps, end);
    }

    async fn assert_duplicate(&mut self, now: &chrono::DateTime<Local>) {
        let fired = self.fired.clone();
        self.tick(now).await;
        assert_eq!(self.fired, fired);
        assert!(self.probe.steps.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn due_scheduler_start_refuses_held_and_unknown_without_retrying_the_same_minute() {
    let scenario = retention::interrupted_retained(Observed::RestoredLive);
    let f = &scenario.fixture;
    let mut scheduled = Scheduled::new(f, None);
    let now = due_minute();
    let before = image(f);
    let held = held(SLOT, scenario.key.operation);
    scheduled.assert_due(&now, 0, End::BeforeJava(&held)).await;
    scheduled
        .assert_duplicate(&(now + chrono::Duration::seconds(10)))
        .await;
    assert_eq!(image(f), before);

    let hold =
        f.base
            .path()
            .join(INDEX_DIR)
            .join(crate::services::server::restore_hold::hold_name(
                &scenario.key,
            ));
    fs::remove_file(&hold).unwrap();
    let mut expected = before;
    assert!(expected
        .remove(hold.strip_prefix(f.base.path()).unwrap())
        .is_some());
    // Emulate the scheduler loop's minute boundary without running the loop.
    scheduled.fired.clear();
    let later = now + chrono::Duration::minutes(1);
    scheduled
        .assert_due(&later, 1, End::BeforeJava(MISSING_INDEX))
        .await;
    assert_eq!(image(f), expected);
}

#[tokio::test]
async fn explicit_release_does_not_start_and_due_tick_revalidates_before_spawn() {
    let scenario = retention::interrupted_retained(Observed::RestoredLive);
    let f = &scenario.fixture;
    let now = due_minute();
    let region = f
        .base
        .path()
        .join(ROOT_DIR)
        .join(SLOT)
        .join("world/region.dat");
    let mut scheduled = Scheduled::new(f, Some(region.clone()));
    let held_image = image(f);
    let review = outcome::review(&scenario, &scenario.key).unwrap();
    let approval = release::Approval::approve(review);
    release::record_at(&scenario, &approval, |_, _| Ok(())).unwrap();
    // Release changes records only; execution still requires an independent Start.
    assert!(scheduled.probe.steps.lock().unwrap().is_empty());
    assert!(scheduled.core.process.running.lock().await.is_empty());
    assert!(scheduled.events.try_recv().is_err());

    // Positive release control, then fresh scheduled admission with deliberate
    // in-lookup loss of a live payload member under the same owning RootPin.
    let before = image(f);
    for (path, expected) in &held_image {
        assert_eq!(before.get(path), Some(expected), "release changed {path:?}");
    }
    let mut admitted = Scheduled::new(f, None);
    admitted
        .assert_due(&now, 0, End::BeforeSpawn(SPAWN_SENTINEL))
        .await;
    admitted
        .assert_duplicate(&(now + chrono::Duration::seconds(10)))
        .await;
    assert_eq!(image(f), before);

    scheduled
        .assert_due(
            &now,
            0,
            End::BeforeSpawn("Restore HOLD storage cannot be verified: tree differs"),
        )
        .await;
    assert!(!region.exists());
    let mut expected = before;
    assert!(expected
        .remove(region.strip_prefix(f.base.path()).unwrap())
        .is_some());
    assert_eq!(image(f), expected);
}

#[tokio::test]
async fn due_scheduler_start_for_verified_empty_root_only_reaches_spawn_sentinel() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let before = image(f);
    let now = due_minute();
    let mut scheduled = Scheduled::new(f, None);
    scheduled
        .assert_due(&now, 0, End::BeforeSpawn(SPAWN_SENTINEL))
        .await;
    scheduled
        .assert_duplicate(&(now + chrono::Duration::seconds(10)))
        .await;
    assert_eq!(image(f), before);
}
