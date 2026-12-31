//! Opt-in Linux fixture for retention, not a production Restore policy.
use super::{test_exchange::Evidence, *};

pub(in crate::services::server) const EXCHANGE_UNKNOWN: &str =
    "Live exchange result unknown; neither tree was cleaned";
pub(in crate::services::server) const SYNC_UNKNOWN: &str =
    "Live exchange parent sync not acknowledged; neither tree was cleaned";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::services::server) struct Binding {
    operation: Uuid,
    container: ((u64, u64), u64),
}

fn name(operation: Uuid) -> OsString {
    format!(".new-job-retained-{}", operation.simple()).into()
}

pub(super) fn create_stage(t: &Target, operation: Uuid, open: &OpenWork) -> Result<WorkDir> {
    t.fresh()?;
    t.base.private()?;
    t.live.private()?;
    // mkdir is exclusive: neither adopt nor clean a prior occupant.
    WorkDir::mkdir(&t.base, name(operation), open)
}

pub(super) fn check_layout(t: &Target, name: &OsStr, container: &Dir, tree: &Dir) -> Result<()> {
    t.fresh()?;
    t.base.private()?;
    t.live.private()?;
    store_child(&t.base, container, &t.live, &t.base.path().join(name))?;
    let mut children = io(fs::read_dir(container.path()))?;
    if io(children.next().ok_or(CHANGED)?)?.file_name() != "live" || children.next().is_some() {
        return Err(CHANGED.into());
    }
    store_child(container, tree, &t.live, &container.path().join("live"))
}

pub(super) fn sync_stage(
    t: &Target,
    stage: &WorkDir,
    leaf: &WorkDir,
    operation: Uuid,
) -> Result<Binding> {
    if stage.name != name(operation) {
        return Err(CHANGED.into());
    }
    check_layout(t, &stage.name, &stage.dir, &leaf.dir)?;
    io(stage.dir.0.sync_all())?; // publish the already-synced staged payload name
    io(t.base.0.sync_all())?; // publish the retention container name, before HOLD
    Ok(Binding {
        operation,
        container: (stage.dir.1, stage.dir.2),
    })
}

pub(in crate::services::server) struct Pinned {
    name: OsString,
    container: Dir,
    tree: Dir,
}

impl Pinned {
    pub(in crate::services::server) fn open(
        t: &Target,
        operation: Uuid,
        binding: Binding,
    ) -> Result<Self> {
        if binding.operation != operation {
            return Err(CHANGED.into());
        }
        let name = name(operation);
        let path = t.base.path().join(&name);
        let container = private_dir(&path)?.ok_or(CHANGED)?;
        if (container.1, container.2) != binding.container {
            return Err(CHANGED.into());
        }
        store_child(&t.base, &container, &t.live, &path)?;
        let tree = private_dir(&container.path().join("live"))?.ok_or(CHANGED)?;
        check_layout(t, &name, &container, &tree)?;
        Ok(Self {
            name,
            container,
            tree,
        })
    }

    pub(in crate::services::server) fn tree(&self) -> &File {
        &self.tree.0
    }

    /// Recheck the names against the checked handles, including the exact
    /// absolute root we would report, not just Target's procfd input path.
    pub(in crate::services::server) fn checked_path(&self, t: &Target) -> Result<PathBuf> {
        check_layout(t, &self.name, &self.container, &self.tree)?;
        t.base.fresh(&t.canonical)?;
        Ok(t.canonical.join(&self.name).join("live"))
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::services::server) enum Fault {
    None,
    RejectExchange,
    ExchangeError,
    ExchangeThenError,
    RootSync,
    ContainerSync,
}

pub(in crate::services::server) fn run(
    target: &Target,
    selected: &Entry,
    operation: Uuid,
    fault: Fault,
    before_exchange: impl FnOnce(Evidence) -> Result<()>,
    exchanged: impl FnOnce(),
) -> Result<RestoreOutcome> {
    fn failed() -> io::Error {
        io::Error::other("fixture lost acknowledgment")
    }
    let ops = RestoreOps {
        retain_operation: Some(operation),
        before_cleanup: |_| panic!("retention must never enter legacy live-tree cleanup"),
        ..match fault {
            Fault::None => RestoreOps::NATIVE,
            Fault::RejectExchange => test_exchange::REJECT_LIVE_EXCHANGE_ATTEMPT,
            Fault::ExchangeError => RestoreOps {
                exchange: |_, _, _, _, _| Err(failed()),
                ..RestoreOps::NATIVE
            },
            Fault::ExchangeThenError => RestoreOps {
                exchange: |from, a, to, b, flags| {
                    rename(from, a, to, b, flags)
                        .expect("the injected error must follow an actual exchange");
                    Err(failed())
                },
                ..RestoreOps::NATIVE
            },
            Fault::RootSync => RestoreOps {
                sync_parent: |_| Err(failed()),
                sync_stage: |_| panic!("unexpected sync after root sync failure"),
                ..RestoreOps::NATIVE
            },
            Fault::ContainerSync => RestoreOps {
                sync_stage: |_| Err(failed()),
                ..RestoreOps::NATIVE
            },
        }
    };
    test_exchange::run(target, selected, before_exchange, exchanged, &ops)
}
