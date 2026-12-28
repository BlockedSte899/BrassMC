use super::*;
use crate::services::server::manager;
use std::sync::atomic::Ordering;

mod recovery;

const ID: &str = "fixture";

struct Fixture {
    _root: tempfile::TempDir,
    settings: Settings,
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let settings = Settings {
            servers_dir: root.path().join("servers").to_str().unwrap().to_owned(),
            ..Default::default()
        };
        let dir = settings.server_folder(ID);
        assert_eq!(dir, root.path().join("servers").join(ID));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            manager::meta_path(&dir),
            br#"{"id":"fixture","name":"Fixture","java":17,"core":"vanilla","mc_version":"1.20.4","jar":"server.jar","min_ram":512,"max_ram":1024,"created_at":"fixture","is_proxy":false,"extension":{"keep":1}}"#,
        )
        .unwrap();
        fs::write(dir.join("server.jar"), b"original").unwrap();
        fs::write(dir.join("world-marker"), b"world").unwrap();
        Self {
            _root: root,
            settings,
            dir,
        }
    }

    fn staged(&self) -> Stage<'_> {
        let stage = Stage::new(&self.settings, ID).unwrap();
        fs::write(stage.work().join("server.jar"), b"candidate").unwrap();
        stage
    }

    fn metadata(&self) -> Vec<u8> {
        fs::read(manager::meta_path(&self.dir)).unwrap()
    }

    fn unchanged(&self, before: &[u8]) {
        assert_eq!(self.metadata(), before);
        assert_eq!(fs::read(self.dir.join("server.jar")).unwrap(), b"original");
        assert_eq!(fs::read(self.dir.join("world-marker")).unwrap(), b"world");
    }
}

fn unexpected_save(_: &Path) -> Result<(), String> {
    panic!("metadata save must not be reached")
}

#[cfg(windows)]
#[test]
fn windows_source_substitution_moves_the_wrong_object_before_detection() {
    let f = Fixture::new();
    let before = f.metadata();
    let stage = f.staged();
    let source = stage.work().to_owned();
    let original = pin(&source).unwrap();
    let retired = f.dir.join("original");
    let dest = f.dir.join(stage.runtime());
    let mut substitute = None;
    let error = stage
        .publish_with(
            &AtomicBool::new(false),
            |_| {
                // Both parent locks and the original object pin are still held.
                // Substitute after the final source check, without changing bytes.
                handoff(&source, &retired).unwrap();
                fs::create_dir(&source).unwrap();
                fs::write(source.join("server.jar"), b"candidate").unwrap();
                substitute = Some(pin(&source).unwrap());
            },
            |moved| assert_ne!(pin(moved).unwrap(), original),
            unexpected_save,
        )
        .unwrap_err();
    assert_eq!(error, CHANGED);
    assert_eq!(pin(&retired).unwrap(), original);
    assert_eq!(pin(&dest).unwrap(), substitute.unwrap());
    assert_eq!(
        fs::symlink_metadata(&source).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    for dir in [retired, dest] {
        assert_eq!(fs::read(dir.join("server.jar")).unwrap(), b"candidate");
    }
    f.unchanged(&before);
}

#[cfg(windows)]
#[test]
fn windows_deny_delete_on_source_conflicts_with_path_move_until_release() {
    let f = Fixture::new();
    let before = f.metadata();
    let stage = f.staged();
    let source = stage.work().to_owned();
    let source_id = pin(&source).unwrap();
    let dest = f.dir.join(stage.runtime());
    let lock = deny_delete(&source).unwrap();
    assert!(handoff(&source, &dest).is_err());
    assert_eq!(source_id, pin(&source).unwrap());
    assert_eq!(fs::read(source.join("server.jar")).unwrap(), b"candidate");
    assert_eq!(
        fs::symlink_metadata(&dest).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    drop(lock);
    handoff(&source, &dest).unwrap();
    assert_eq!(source_id, pin(&dest).unwrap());
    assert_eq!(fs::read(dest.join("server.jar")).unwrap(), b"candidate");
    f.unchanged(&before);
}

#[test]
fn late_destination_after_precheck_preserves_both_directory_handles_and_bytes() {
    for occupied in [false, true] {
        let f = Fixture::new();
        let before = f.metadata();
        let stage = f.staged();
        let source = stage.work().to_owned();
        let source_id = pin(&source).unwrap();
        let dest = f.dir.join(stage.runtime());
        // Keep the same parent sharing constraints for the collision and
        // the free-name control, even after publish_with consumes the stage.
        #[cfg(windows)]
        let _parents = [
            deny_delete(&f.dir).unwrap(),
            deny_delete(&stage.wrapper.path).unwrap(),
        ];
        let mut foreign = None;
        let error = stage
            .publish_with(
                &AtomicBool::new(false),
                |target| {
                    // No sleep, scheduling assumptions or elevated privileges.
                    // The final absence check has already passed on Windows.
                    assert_eq!(
                        fs::symlink_metadata(target).unwrap_err().kind(),
                        std::io::ErrorKind::NotFound
                    );
                    fs::create_dir(target).unwrap();
                    if occupied {
                        fs::write(target.join("server.jar"), b"\0foreign\xff\r\n").unwrap();
                    }
                    foreign = Some(pin(target).unwrap());
                },
                |_| panic!("must not move over a late destination"),
                unexpected_save,
            )
            .unwrap_err();
        eprintln!("late destination occupied={occupied}: {error}");
        let target_id = foreign.expect("fault injection must run");
        assert_ne!(source_id, target_id);
        assert_eq!(source_id, pin(&source).unwrap());
        assert_eq!(target_id, pin(&dest).unwrap());
        assert_eq!(fs::read(source.join("server.jar")).unwrap(), b"candidate");
        assert_eq!(fs::read_dir(&source).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), usize::from(occupied));
        if occupied {
            assert_eq!(
                fs::read(dest.join("server.jar")).unwrap(),
                b"\0foreign\xff\r\n"
            );
        }
        // Rule out a source that could never be moved, even to a free name.
        let control = f
            .dir
            .join(format!("{RUNTIME_PREFIX}{}", uuid::Uuid::new_v4().simple()));
        assert_ne!(control, dest);
        handoff(&source, &control).unwrap();
        assert_eq!(source_id, pin(&control).unwrap());
        assert_eq!(target_id, pin(&dest).unwrap());
        assert_eq!(fs::read(control.join("server.jar")).unwrap(), b"candidate");
        f.unchanged(&before);
    }
}

#[test]
fn init_failure_retires_empty_wrapper_but_not_foreign_occupants() {
    let f = Fixture::new();
    let before = f.metadata();
    for replaced in [false, true] {
        let mut created = None;
        let result = Stage::new_with(&f.settings, ID, |path| {
            created = Some(path.to_owned());
            if replaced {
                fs::rename(path, f.dir.join("retired")).unwrap();
                fs::create_dir(path).unwrap();
                fs::write(path.join("foreign"), b"not ours").unwrap();
            }
            Err("injected init failure".into())
        });
        assert_eq!(result.err().as_deref(), Some("injected init failure"));
        let path = created.unwrap();
        if replaced {
            assert_eq!(fs::read(path.join("foreign")).unwrap(), b"not ours");
            assert!(f.dir.join("retired").is_dir());
        } else {
            assert_eq!(
                fs::symlink_metadata(path).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
        f.unchanged(&before);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn substituted_symlink_is_neither_followed_nor_cleaned() {
    let f = Fixture::new();
    let stage = Stage::new(&f.settings, ID).unwrap();
    let path = stage.work().to_owned();
    let outside = f.dir.join("unrelated");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("user"), b"user").unwrap();
    fs::rename(&path, f.dir.join("moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    assert!(stage
        .publish(&AtomicBool::new(false), unexpected_save)
        .is_err());
    assert_eq!(fs::read_link(path).unwrap(), outside);
    assert_eq!(fs::read(outside.join("user")).unwrap(), b"user");
}

#[test]
fn empty_scratch_is_removed_but_unexpected_children_survive_drop() {
    let f = Fixture::new();
    let empty = Stage::new(&f.settings, ID).unwrap();
    let parent = empty.wrapper.path.clone();
    drop(empty);
    assert!(!parent.exists());
    let stage = Stage::new(&f.settings, ID).unwrap();
    let child = stage.work().join("foreign");
    let sibling = stage.wrapper.path.join("unrelated");
    fs::write(&child, b"child").unwrap();
    fs::write(&sibling, b"sibling").unwrap();
    drop(stage);
    assert_eq!(fs::read(child).unwrap(), b"child");
    assert_eq!(fs::read(sibling).unwrap(), b"sibling");
}

#[test]
fn replacing_empty_work_or_wrapper_cannot_redirect_publish_or_cleanup() {
    let f = Fixture::new();
    let before = f.metadata();
    for wrapper in [false, true] {
        let stage = Stage::new(&f.settings, ID).unwrap();
        let work = stage.work().to_owned();
        let parent = stage.wrapper.path.clone();
        let dest = f.dir.join(stage.runtime());
        let moved = f.dir.join(format!("old-work-{wrapper}"));
        fs::rename(&work, &moved).unwrap();
        if wrapper {
            fs::rename(&parent, f.dir.join("old-parent")).unwrap();
            fs::create_dir(&parent).unwrap();
            // Keep the real work object: only its parent changed.
            fs::rename(&moved, &work).unwrap();
        } else {
            fs::create_dir(&work).unwrap();
        }
        let error = stage
            .publish(&AtomicBool::new(false), unexpected_save)
            .unwrap_err();
        assert_eq!(error, CHANGED);
        assert!(!dest.exists());
        assert!(work.is_dir());
        if !wrapper {
            assert!(moved.is_dir());
        }
        f.unchanged(&before);
    }
}

#[test]
fn positive_control_moves_the_pinned_directory_before_save_callback() {
    let f = Fixture::new();
    let before = f.metadata();
    let stage = f.staged();
    let source = stage.work().to_owned();
    let original = pin(&source).unwrap();
    let wrapper = stage.wrapper.path.clone();
    let dest = f.dir.join(stage.runtime());
    let mut reached = false;
    stage
        .publish(&AtomicBool::new(false), |_| {
            assert_eq!(pin(&dest).unwrap(), original);
            assert_eq!(fs::read(dest.join("server.jar")).unwrap(), b"candidate");
            assert_eq!(
                fs::symlink_metadata(&source).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
            reached = true;
            Ok(())
        })
        .unwrap();
    assert!(reached);
    assert_eq!(pin(&dest).unwrap(), original);
    assert!(!wrapper.exists());
    f.unchanged(&before);
}

#[test]
fn runtime_collision_preserves_even_empty_directory_and_candidate() {
    let f = Fixture::new();
    let before = f.metadata();
    for occupied in [false, true] {
        let stage = f.staged();
        let candidate = stage.work().join("server.jar");
        let dest = f.dir.join(stage.runtime());
        fs::create_dir(&dest).unwrap();
        let original = pin(&dest).unwrap();
        if occupied {
            fs::write(dest.join("user"), b"user").unwrap();
        }
        let error = stage
            .publish(&AtomicBool::new(false), unexpected_save)
            .unwrap_err();
        #[cfg(not(target_os = "linux"))]
        assert_eq!(error, "Version runtime destination already exists");
        #[cfg(target_os = "linux")]
        assert!(!error.is_empty());
        assert_eq!(original, pin(&dest).unwrap());
        assert!(!dest.join("server.jar").exists());
        if occupied {
            assert_eq!(fs::read(dest.join("user")).unwrap(), b"user");
        }
        assert_eq!(fs::read(candidate).unwrap(), b"candidate");
        f.unchanged(&before);
    }
}

#[test]
fn cancellation_on_either_side_of_move_never_calls_save_or_deletes_payload() {
    let f = Fixture::new();
    let before = f.metadata();
    for cancel_first in [true, false] {
        let stage = f.staged();
        let work = stage.work().to_owned();
        let dest = f.dir.join(stage.runtime());
        let cancel = AtomicBool::new(cancel_first);
        let error = stage
            .publish_with(
                &cancel,
                |_| {},
                |_| {
                    assert!(!cancel_first);
                    cancel.store(true, Ordering::Release);
                },
                unexpected_save,
            )
            .unwrap_err();
        assert_eq!(error, "Job cancelled");
        assert_eq!(dest.exists(), !cancel_first);
        assert_eq!(work.exists(), cancel_first);
        let kept = if cancel_first { work } else { dest };
        assert_eq!(fs::read(kept.join("server.jar")).unwrap(), b"candidate");
        f.unchanged(&before);
    }
}

#[test]
fn swapped_runtime_with_identical_bytes_is_not_adopted_or_removed() {
    let f = Fixture::new();
    let before = f.metadata();
    let stage = f.staged();
    let dest = f.dir.join(stage.runtime());
    let moved = f.dir.join("moved");
    let error = stage
        .publish_with(
            &AtomicBool::new(false),
            |_| {},
            |published| {
                fs::rename(published, &moved).unwrap();
                fs::create_dir(published).unwrap();
                fs::copy(moved.join("server.jar"), published.join("server.jar")).unwrap();
                fs::write(published.join("user"), b"foreign").unwrap();
            },
            unexpected_save,
        )
        .unwrap_err();
    assert_eq!(error, CHANGED);
    assert_eq!(fs::read(dest.join("user")).unwrap(), b"foreign");
    for dir in [dest, moved] {
        assert_eq!(fs::read(dir.join("server.jar")).unwrap(), b"candidate");
    }
    f.unchanged(&before);
}

#[cfg(target_os = "linux")]
#[test]
fn parent_swap_after_move_refuses_even_the_original_server_and_runtime() {
    let f = Fixture::new();
    let before = f.metadata();
    let stage = f.staged();
    let wrapper = stage.wrapper.path.clone();
    let dest = f.dir.join(stage.runtime());
    let servers = f.settings.servers_dir();
    let retired = servers.with_file_name("retired");
    let result = stage.publish_with(
        &AtomicBool::new(false),
        |_| {},
        |published| {
            fs::rename(&servers, &retired).unwrap();
            fs::create_dir(&servers).unwrap();
            fs::rename(retired.join(ID), &f.dir).unwrap();
            assert_eq!(pin(published).unwrap(), pin(&dest).unwrap());
        },
        unexpected_save,
    );
    assert!(result.is_err());
    assert!(wrapper.is_dir(), "do not clean through a different parent");
    assert_eq!(fs::read(dest.join("server.jar")).unwrap(), b"candidate");
    f.unchanged(&before);
}

#[test]
fn metadata_failure_does_not_roll_back_by_runtime_path() {
    let f = Fixture::new();
    let before = f.metadata();
    let stage = f.staged();
    let dest = f.dir.join(stage.runtime());
    let moved = f.dir.join("moved");
    let error = stage
        .publish(&AtomicBool::new(false), |server| {
            // Even the last successful directory check is not ownership forever.
            let runtime = server.join(dest.file_name().unwrap());
            fs::rename(&runtime, &moved).unwrap();
            fs::create_dir(&runtime).unwrap();
            fs::write(runtime.join("user"), b"foreign").unwrap();
            Err("injected save failure".into())
        })
        .unwrap_err();
    assert_eq!(error, "injected save failure");
    assert_eq!(fs::read(dest.join("user")).unwrap(), b"foreign");
    assert_eq!(fs::read(moved.join("server.jar")).unwrap(), b"candidate");
    f.unchanged(&before);

    production_retains_runtime_on_metadata_failure();

    // This named test is mandatory in the Windows 12-test staging gate.
    // Linux discovers the same counted model as a separate workspace test.
    #[cfg(windows)]
    recovery::recovery_matrix();
}

fn production_retains_runtime_on_metadata_failure() {
    let f = Fixture::new();
    let meta = manager::load_meta(&f.dir).unwrap();
    let before = f.metadata();
    let work = f.dir.join("staged");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("server.jar"), b"candidate").unwrap();
    let candidate = pin(&work).unwrap();

    // Block the real persist, not the runtime rename. Obtain the platform's
    // error from save_meta itself rather than matching a localized OS message.
    let path = manager::meta_path(&f.dir);
    let saved = f.dir.join("saved.json");
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("user"), b"foreign").unwrap();
    let expected = manager::save_meta(&f.dir, &meta).unwrap_err();
    let error = manager::publish_version_runtime(
        &f.dir,
        &work,
        &meta,
        "1.21.1".into(),
        &None,
        "server.jar",
    )
    .unwrap_err();
    assert_eq!(error, expected);
    assert_eq!(
        fs::symlink_metadata(&work).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    let mut runtimes = fs::read_dir(&f.dir)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(RUNTIME_PREFIX)
        });
    let dest = runtimes.next().expect("published runtime missing").path();
    assert!(runtimes.next().is_none());
    assert_eq!(pin(&dest).unwrap(), candidate);
    assert_eq!(fs::read(dest.join("server.jar")).unwrap(), b"candidate");
    assert_eq!(fs::read(path.join("user")).unwrap(), b"foreign");
    assert_eq!(fs::read(saved).unwrap(), before);
    assert_eq!(fs::read(f.dir.join("server.jar")).unwrap(), b"original");
    assert_eq!(fs::read(f.dir.join("world-marker")).unwrap(), b"world");
}

#[test]
fn probe_retains_runtime_on_real_metadata_write_failure() {
    let f = Fixture::new();
    let meta = manager::load_meta(&f.dir).unwrap();
    let before = f.metadata();
    let stage = f.staged();
    let dest = f.dir.join(stage.runtime());
    let path = manager::meta_path(&f.dir);
    let saved = f.dir.join("saved.json");
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("user"), b"foreign").unwrap();
    let mut attempted = false;
    let result = stage.publish(&AtomicBool::new(false), |server| {
        attempted = true;
        manager::save_meta(server, &meta)
    });
    assert!(attempted && result.is_err());
    assert_eq!(fs::read(dest.join("server.jar")).unwrap(), b"candidate");
    assert_eq!(fs::read(path.join("user")).unwrap(), b"foreign");
    assert_eq!(fs::read(saved).unwrap(), before);
    assert_eq!(fs::read(f.dir.join("server.jar")).unwrap(), b"original");
    assert_eq!(fs::read(f.dir.join("world-marker")).unwrap(), b"world");
}
