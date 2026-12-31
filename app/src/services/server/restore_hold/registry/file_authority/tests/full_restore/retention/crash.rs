use super::*;

const ARGS: [&str; 2] = [
    "--exact",
    "services::server::restore_hold::registry::file_authority::tests::full_restore::retention::crash::full_restore_retention_survives_exit_at_native_boundary",
];
const PRE_EXCHANGE: &str = "retention-before-native-exchange";
const POST_EXCHANGE: &str = "retention-after-native-exchange";
const POST_SYNC: &str = "retention-after-parent-syncs";
const EXIT_PRE_EXCHANGE: i32 = 92;
const EXIT_POST_EXCHANGE: i32 = 93;
const EXIT_POST_SYNC: i32 = 94;

fn child_cut(cwd: &File, phase: &str) {
    with_child_registration(cwd, |key, registry, authority| {
        key.validate().unwrap();
        assert_eq!(key.profile, registry.binding.profile);
        assert_eq!(key.registered_root, registry.binding.registered_root);
        let (target, _) = open_target(cwd, &authority.root);
        let result = test_retention::run(
            &target,
            &selected(&target),
            key.operation,
            Fault::None,
            |evidence| {
                let intent = intent_at(key.clone(), evidence);
                let binding = intent.retention.expect("retention binding at boundary");
                registry.prepare(authority, &intent).unwrap();
                assert_eq!(exact_retention(registry, authority, &key)?.1, intent);
                // The existing checkpoint reached us after the pre-exchange
                // directory syncs. Check both pre-exchange roles under the pin.
                let live = authority.root.pin_live_for(&target)?;
                let retained = Pinned::open(&target, key.operation, binding)?;
                assert_eq!(object(&live), intent.live_before);
                assert_eq!(object(retained.tree()), intent.staged_before);
                assert_tree(&live, CURRENT);
                assert_tree(retained.tree(), SNAPSHOT);
                assert_locked(cwd);
                if phase == PRE_EXCHANGE {
                    process::exit(EXIT_PRE_EXCHANGE);
                }
                Ok(())
            },
            || {
                assert_locked(cwd);
                if phase == POST_EXCHANGE {
                    // Native exchange returned success; the post-exchange
                    // parent syncs have not yet been called.
                    process::exit(EXIT_POST_EXCHANGE);
                }
                assert_eq!(phase, POST_SYNC);
            },
        );
        assert_eq!(phase, POST_SYNC);
        assert_eq!(result, Ok(RestoreOutcome::Applied));
        assert_locked(cwd);
        // Both native parent syncs returned in the child. No Restore result
        // or binding is sent to the parent.
        process::exit(EXIT_POST_SYNC);
    });
}

pub(super) fn interrupted(observed: Observed) -> Scenario {
    let (phase, code) = match observed {
        Observed::OriginalLive => (PRE_EXCHANGE, EXIT_PRE_EXCHANGE),
        Observed::RestoredLive => (POST_EXCHANGE, EXIT_POST_EXCHANGE),
    };
    let scenario = Scenario::new();
    run_restore_child(&scenario, ARGS, phase, code);
    scenario
}

#[test]
fn full_restore_retention_survives_exit_at_native_boundary() {
    if let Some((phase, cwd)) = child_fixture(ARGS, &[PRE_EXCHANGE, POST_EXCHANGE, POST_SYNC]) {
        child_cut(&cwd, &phase);
        panic!("authenticated retention child must exit without unwinding");
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (phase, code, swapped) in [
        (PRE_EXCHANGE, EXIT_PRE_EXCHANGE, false),
        (POST_EXCHANGE, EXIT_POST_EXCHANGE, true),
        (POST_SYNC, EXIT_POST_SYNC, true),
    ] {
        let scenario = Scenario::new();
        run_restore_child(&scenario, ARGS, phase, code);
        let prepared = with_journals(&scenario.fixture, |_, registry, authority| {
            let (_, intent) = exact_retention(registry, authority, &scenario.key)?;
            Ok(Prepared {
                intent,
                journals: journals(&scenario),
            })
        })
        .unwrap();
        assert_retained(&scenario, &prepared, swapped);
        runtime.block_on(start::assert_held(&scenario));
        assert_retained(&scenario, &prepared, swapped);
    }
}
