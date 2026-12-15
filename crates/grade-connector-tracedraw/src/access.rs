use grade_connector_ipc::JsonRpcRequest;
use grade_core::authorization::{CommercialSession, ProtectedCommand};

/// The production worker has no trusted licensing adapter yet. Neither CLI
/// flags nor RPC data can populate this field. See ADR 0002 §4.
#[derive(Default)]
pub struct Access(Option<CommercialSession>);

impl Access {
    pub fn ready(&self) -> bool {
        self.0.is_some()
    }

    pub fn authorize(&mut self, req: &JsonRpcRequest, session: &str) -> bool {
        let Some(gate) = &mut self.0 else {
            return false;
        };
        let field = |key: &str| req.params[key].as_str().unwrap_or_default();
        let command = ProtectedCommand {
            session_id: field("session_id"),
            operation_id: field("operation_id"),
            idempotency_key: field("idempotency_key"),
            expected_revision_sha256: field("expected_revision_sha256"),
        };
        command.session_id == session && gate.authorize(command).is_ok()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use grade_connector_ipc::METHOD_EXPORT_UNIT;
    use grade_core::authorization::{Binding, BootTime, Grant, GrantKind};

    #[test]
    fn worker_verifies_its_own_grant_and_reserves_commands_independently() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let grant = Grant {
            binding: Binding {
                subscription: [1; 16],
                device: [2; 16],
                grant: [3; 16],
                paid_period: [4; 16],
                challenge: [5; 16],
            },
            issued_utc: 1_800_000_000,
            commercial_until_utc: 1_801_000_000,
            offline_until_utc: 1_800_001_000,
            kind: GrantKind::Normal,
        };
        let anchor = BootTime::sample().unwrap();
        let signature = key.sign(&grant.signing_bytes()).to_bytes();
        let verify = |signature| {
            CommercialSession::verify(
                "A",
                key.verifying_key().to_bytes(),
                grant.binding,
                anchor.clone(),
                grant,
                signature,
            )
        };
        let mut core = verify(signature).unwrap();
        assert!(verify([0; 64]).is_err());
        let mut worker = Access(Some(verify(signature).unwrap()));
        let hash = "a".repeat(64);
        let command = ProtectedCommand {
            session_id: "A",
            operation_id: "op1",
            idempotency_key: "key1",
            expected_revision_sha256: &hash,
        };
        let mut req = JsonRpcRequest::new(
            1,
            METHOD_EXPORT_UNIT,
            serde_json::json!({
                "session_id":"A","operation_id":"op1","expected_revision_sha256":hash
            }),
        );
        assert!(!worker.authorize(&req, "A"));
        req.params["idempotency_key"] = "key1".into();
        assert!(!worker.authorize(&req, "B"));
        core.authorize(command).unwrap();
        assert!(worker.authorize(&req, "A"));
        req.id += 1;
        assert!(!worker.authorize(&req, "A"));
        assert!(core.authorize(command).is_err());
    }
}
