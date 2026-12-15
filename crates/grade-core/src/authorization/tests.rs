use super::*;
use ed25519_dalek::{Signer, SigningKey};

const ISSUED: u64 = 1_800_000_000;
const HOUR: u64 = 3600;

fn clock(seconds: u64) -> BootTime {
    BootTime {
        boot_id: "boot-A".into(),
        elapsed: Duration::from_secs(seconds),
    }
}

fn claims() -> Grant {
    Grant {
        binding: Binding {
            subscription: [1; 16],
            device: [2; 16],
            grant: [3; 16],
            paid_period: [4; 16],
            challenge: [5; 16],
        },
        issued_utc: ISSUED,
        commercial_until_utc: ISSUED + 360 * HOUR,
        offline_until_utc: ISSUED + 300 * HOUR,
        kind: GrantKind::Normal,
    }
}

fn open(grant: Grant) -> Result<CommercialSession, Denied> {
    let signer = SigningKey::from_bytes(&[17; 32]);
    let signature = signer.sign(&grant.signing_bytes()).to_bytes();
    CommercialSession::verify(
        "session",
        signer.verifying_key().to_bytes(),
        claims().binding,
        clock(0),
        grant,
        signature,
    )
}

fn command() -> ProtectedCommand<'static> {
    ProtectedCommand {
        session_id: "session",
        operation_id: "op",
        idempotency_key: "key",
        expected_revision_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    }
}

#[test]
fn rejects_forgery_wrong_key_and_mismatched_trusted_context() {
    let signer = SigningKey::from_bytes(&[17; 32]);
    let mut grant = claims();
    let signature = signer.sign(&grant.signing_bytes()).to_bytes();
    let verify = |key, grant| {
        CommercialSession::verify("session", key, claims().binding, clock(0), grant, signature)
    };
    assert!(matches!(
        verify(
            SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes(),
            grant
        ),
        Err(Denied::Signature)
    ));
    grant.offline_until_utc += 1;
    assert!(matches!(
        verify(signer.verifying_key().to_bytes(), grant),
        Err(Denied::Signature)
    ));
    for binding in [
        Binding {
            device: [9; 16],
            ..claims().binding
        },
        Binding {
            subscription: [9; 16],
            ..claims().binding
        },
        Binding {
            grant: [9; 16],
            ..claims().binding
        },
        Binding {
            paid_period: [9; 16],
            ..claims().binding
        },
        Binding {
            challenge: [9; 16],
            ..claims().binding
        },
    ] {
        assert!(matches!(
            open(Grant {
                binding,
                ..claims()
            }),
            Err(Denied::Binding)
        ));
    }
}

#[test]
fn deadlines_are_exclusive_and_never_renewed_by_reopening() {
    for (days_left, signed_hours, kind, hours) in [
        (15, 300, GrantKind::Normal, 168),
        (8, 300, GrantKind::Normal, 96),
        (7, 300, GrantKind::Normal, 72),
        (5, 300, GrantKind::Normal, 72),
        (5, 18, GrantKind::Normal, 18),
        (1, 300, GrantKind::Normal, 24),
        (5, 300, GrantKind::Emergency24, 24),
        (6, 300, GrantKind::Emergency72, 72),
        (6, 300, GrantKind::Emergency168, 144),
        (6, 12, GrantKind::Emergency168, 12),
    ] {
        let grant = Grant {
            kind,
            commercial_until_utc: ISSUED + days_left * 24 * HOUR,
            offline_until_utc: ISSUED + signed_hours * HOUR,
            ..claims()
        };
        assert_eq!(
            open(grant)
                .unwrap()
                .authorize_at(command(), clock(hours * HOUR - 1)),
            Ok(())
        );
        assert_eq!(
            open(grant)
                .unwrap()
                .authorize_at(command(), clock(hours * HOUR)),
            Err(Denied::Expired)
        );
    }
}

#[test]
fn lost_continuity_revocation_and_replay_are_denied() {
    let mut session = open(claims()).unwrap();
    let op = command();
    for invalid in [
        ProtectedCommand {
            session_id: "other",
            ..op
        },
        ProtectedCommand {
            expected_revision_sha256: "invalid",
            ..op
        },
        ProtectedCommand {
            idempotency_key: "",
            ..op
        },
    ] {
        assert_eq!(
            session.authorize_at(invalid, clock(3)),
            Err(Denied::Command)
        );
    }
    assert_eq!(session.authorize_at(op, clock(3)), Ok(()));
    for replay in [
        op,
        ProtectedCommand {
            operation_id: "next",
            ..op
        },
        ProtectedCommand {
            idempotency_key: "next",
            ..op
        },
    ] {
        assert_eq!(session.authorize_at(replay, clock(4)), Err(Denied::Replay));
    }
    let next = ProtectedCommand {
        operation_id: "next",
        idempotency_key: "next",
        ..op
    };
    assert_eq!(session.authorize_at(next, clock(5)), Ok(()));
    assert_eq!(session.authorize_at(op, clock(4)), Err(Denied::Clock));
    assert_eq!(session.authorize_at(op, clock(6)), Err(Denied::Clock));
    let reboot = BootTime {
        boot_id: "boot-B".into(),
        ..clock(9)
    };
    assert_eq!(
        open(claims()).unwrap().authorize_at(op, reboot),
        Err(Denied::Clock)
    );
    let mut session = open(claims()).unwrap();
    session.revoke();
    assert_eq!(session.authorize_at(op, clock(1)), Err(Denied::Revoked));
}
