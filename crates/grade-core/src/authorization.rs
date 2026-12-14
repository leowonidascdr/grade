//! Commercial authorization policy (ADR 0002, §§10–11).
//! Each process verifies the server signature independently. The public key,
//! current binding and original time sample must come from a trusted licensing
//! adapter, never from the editor RPC, command line or editable project data.

use ed25519_dalek::{Signature, VerifyingKey};
use std::collections::HashSet;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    Signature,
    Binding,
    Clock,
    Expired,
    Revoked,
    Command,
    Replay,
}

/// The licensing adapter must retain the latest authenticated binding and
/// original pre-request sample together. Reopening must never re-anchor a grant.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub subscription: [u8; 16],
    pub device: [u8; 16],
    pub grant: [u8; 16],
    pub paid_period: [u8; 16],
    pub challenge: [u8; 16],
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum GrantKind {
    Normal = 0,
    Emergency24 = 1,
    Emergency72 = 2,
    Emergency168 = 3,
}

/// UTC values are Unix seconds. For emergency reauthorization the signed
/// offline deadline must retain the original server-authorized end time.
#[derive(Clone, Copy)]
pub struct Grant {
    pub binding: Binding,
    pub issued_utc: u64,
    pub commercial_until_utc: u64,
    pub offline_until_utc: u64,
    pub kind: GrantKind,
}

impl Grant {
    /// Domain-separated, fixed-width representation independent of JSON.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut bytes = b"Grade/commercial-grant/v1\0".to_vec();
        let b = &self.binding;
        for id in [
            b.subscription,
            b.device,
            b.grant,
            b.paid_period,
            b.challenge,
        ] {
            bytes.extend_from_slice(&id);
        }
        for time in [
            self.issued_utc,
            self.commercial_until_utc,
            self.offline_until_utc,
        ] {
            bytes.extend_from_slice(&time.to_be_bytes());
        }
        bytes.push(self.kind as u8);
        bytes
    }

    fn lifetime(&self) -> Result<Duration, Denied> {
        const HOUR: u64 = 3600;
        let remaining = self.commercial_until_utc.saturating_sub(self.issued_utc);
        let limit = match self.kind {
            // The final-week timer starts at the boundary, or at validation
            // when the server issued this grant inside the last week.
            GrantKind::Normal => (168 * HOUR).min(remaining.saturating_sub(168 * HOUR) + 72 * HOUR),
            GrantKind::Emergency24 => 24 * HOUR,
            GrantKind::Emergency72 => 72 * HOUR,
            GrantKind::Emergency168 => 168 * HOUR,
        };
        let signed = self.offline_until_utc.saturating_sub(self.issued_utc);
        let seconds = limit.min(remaining).min(signed);
        if seconds == 0 {
            return Err(Denied::Expired);
        }
        Ok(Duration::from_secs(seconds))
    }
}

/// Continuous elapsed time since boot, including system suspend.
#[derive(Clone)]
pub struct BootTime {
    boot_id: String,
    elapsed: Duration,
}

impl BootTime {
    #[cfg(target_os = "linux")]
    pub fn sample() -> Result<Self, Denied> {
        use rustix::time::{ClockId, clock_gettime};
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|_| Denied::Clock)?;
        if boot_id.trim().is_empty() {
            return Err(Denied::Clock);
        }
        let elapsed = clock_gettime(ClockId::Boottime)
            .try_into()
            .map_err(|_| Denied::Clock)?;
        Ok(Self { boot_id, elapsed })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn sample() -> Result<Self, Denied> {
        // No wall-clock fallback on platforms lacking a continuous-time adapter.
        Err(Denied::Clock)
    }
}

#[derive(Clone, Copy)]
pub struct ProtectedCommand<'a> {
    pub session_id: &'a str,
    pub operation_id: &'a str,
    pub idempotency_key: &'a str,
    pub expected_revision_sha256: &'a str,
}

/// One instance per live session per process. No mutable grant data or
/// reusable success token crosses the IPC boundary.
pub struct CommercialSession {
    session_id: String,
    anchor: BootTime,
    lifetime: Duration,
    last_seen: Duration,
    stopped: Option<Denied>,
    operations: HashSet<String>,
    keys: HashSet<String>,
}

impl CommercialSession {
    /// Verifies once at session setup. Time and replay are checked on every
    /// command, before any effects, using the immutable verified deadline.
    pub fn verify(
        session_id: &str,
        trusted_public_key: [u8; 32],
        expected: Binding,
        anchor: BootTime,
        grant: Grant,
        signature: [u8; 64],
    ) -> Result<Self, Denied> {
        let key = VerifyingKey::from_bytes(&trusted_public_key).map_err(|_| Denied::Signature)?;
        key.verify_strict(&grant.signing_bytes(), &Signature::from_bytes(&signature))
            .map_err(|_| Denied::Signature)?;
        if session_id.trim().is_empty() || grant.binding != expected {
            return Err(Denied::Binding);
        }
        Ok(Self {
            session_id: session_id.to_owned(),
            last_seen: anchor.elapsed,
            anchor,
            lifetime: grant.lifetime()?,
            stopped: None,
            operations: HashSet::new(),
            keys: HashSet::new(),
        })
    }

    pub fn revoke(&mut self) {
        self.stopped = Some(Denied::Revoked);
    }

    pub fn authorize(&mut self, command: ProtectedCommand<'_>) -> Result<(), Denied> {
        self.authorize_at(command, BootTime::sample()?)
    }

    fn authorize_at(&mut self, command: ProtectedCommand<'_>, now: BootTime) -> Result<(), Denied> {
        if let Some(reason) = self.stopped {
            return Err(reason);
        }
        if now.boot_id != self.anchor.boot_id || now.elapsed < self.last_seen {
            self.stopped = Some(Denied::Clock);
            return Err(Denied::Clock);
        }
        self.last_seen = now.elapsed;
        if now.elapsed - self.anchor.elapsed >= self.lifetime {
            self.stopped = Some(Denied::Expired);
            return Err(Denied::Expired);
        }

        let op = command.operation_id;
        let key = command.idempotency_key;
        let revision = command.expected_revision_sha256;
        if command.session_id != self.session_id
            || [op, key]
                .iter()
                .any(|id| id.trim().is_empty() || id.len() > 128)
            || revision.len() != 64
            || !revision.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Denied::Command);
        }
        if self.operations.contains(op) || self.keys.contains(key) {
            return Err(Denied::Replay);
        }
        // Reserve both identities before dispatch. A failed operation requires
        // reconciliation, not an automatic retry with either original ID.
        self.operations.insert(op.to_owned());
        self.keys.insert(key.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
