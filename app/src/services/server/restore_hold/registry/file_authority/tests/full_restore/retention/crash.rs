use super::*;
use serde::{Deserialize, Serialize};
use std::io::Write;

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
const HANDOFF_PREFIX: &str = "ZINCMC_RETENTION_HANDOFF_V1 ";
const MAX_HANDOFF: usize = 2048;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HoldImage {
    object: Object,
    sha256: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    binding: RetentionBinding,
    intent: Intent,
    hold: HoldImage,
}

fn hold_image(registry: &Registry<'_>, key: &Key) -> HoldImage {
    let store = &registry.store;
    let (raw, object) = store.read_bytes(&store.path(key)).unwrap();
    HoldImage {
        object,
        sha256: Sha256::digest(raw).into(),
    }
}

fn write_handoff(handoff: &Handoff) {
    let payload = serde_json::to_string(handoff).unwrap();
    assert!(payload.len() <= MAX_HANDOFF);
    // Bypass libtest's print capture without changing the exact child args.
    // This is redirected test output, not a journal or a persisted receipt.
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "\n{HANDOFF_PREFIX}{payload}").unwrap();
    stdout.flush().unwrap();
}

fn read_handoff(output: &str) -> Handoff {
    assert!(
        output.len() < CHILD_LOG_LIMIT as usize,
        "truncated child log"
    );
    let mut frames = output
        .split_inclusive('\n')
        .filter_map(|line| line.strip_prefix(HANDOFF_PREFIX));
    let payload = frames
        .next()
        .and_then(|frame| frame.strip_suffix('\n'))
        .expect("expected one complete retention handoff");
    assert!(frames.next().is_none(), "duplicate retention handoff");
    assert!(payload.len() <= MAX_HANDOFF, "oversized retention handoff");
    serde_json::from_str(payload).unwrap()
}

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
                let binding = evidence.retention.expect("retention binding at boundary");
                let intent = intent_at(key.clone(), evidence);
                registry.prepare(authority, &intent).unwrap();
                // The existing checkpoint reached us after the pre-exchange
                // directory syncs. Check both pre-exchange roles under the pin.
                let live = authority.root.pin_live_for(&target)?;
                let retained = Pinned::open(&target, key.operation, binding)?;
                assert_eq!(object(&live), intent.live_before);
                assert_eq!(object(retained.tree()), intent.staged_before);
                assert_tree(&live, CURRENT);
                assert_tree(retained.tree(), SNAPSHOT);
                assert_locked(cwd);
                let hold = hold_image(registry, &key);
                write_handoff(&Handoff {
                    binding,
                    intent,
                    hold,
                });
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
        // Both native parent syncs returned in the child. No completion is
        // returned to the parent; the only handoff was the pre-exchange data.
        process::exit(EXIT_POST_SYNC);
    });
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
        // The launcher requires the exact expected exit code before parsing.
        let log = run_restore_child(&scenario, ARGS, phase, code);
        let Handoff {
            binding,
            intent,
            hold,
        } = read_handoff(&log);
        assert_eq!(intent.key, scenario.key);
        with_journals(&scenario.fixture, |_, registry, authority| {
            let (_, verified) = exact_intent(registry, authority, &scenario.key)?;
            assert_eq!(verified, intent);
            assert_eq!(hold_image(registry, &scenario.key), hold);
            Ok(())
        })
        .unwrap();
        let prepared = Prepared {
            binding,
            intent,
            journals: journals(&scenario),
        };
        assert_retained(&scenario, &prepared, swapped);
        runtime.block_on(start::assert_held(&scenario));
        assert_retained(&scenario, &prepared, swapped);
    }
}
