use crate::art::SizeKey;
use crate::geometry::Size;

const SIZE_EPSILON_MM: f64 = 1e-6;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct BindingId(pub u64);

impl BindingId {
    pub fn next(self) -> Result<Self, BindingError> {
        inc(self.0).map(Self)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SessionState {
    #[default]
    Disconnected,
    Simulated,
    Connected,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EditorSession {
    pub state: SessionState,
    pub inspect: bool,
    pub select: bool,
    pub bounds: bool,
    pub clip_to_mold: bool,
}

impl EditorSession {
    pub fn validate(&self, select: bool, bounds: bool) -> Result<(), BindingError> {
        if self.state != SessionState::Connected {
            return Err(BindingError::SessionNotReady(self.state));
        }
        match (self.inspect, !select || self.select, !bounds || self.bounds) {
            (true, true, true) => Ok(()),
            (false, _, _) => Err(BindingError::MissingCapability("inspect")),
            (_, false, _) => Err(BindingError::MissingCapability("select")),
            (_, _, false) => Err(BindingError::MissingCapability("bounds")),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct MasterSource {
    pub reference: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum MasterStatus {
    #[default]
    Unset,
    Unverified,
    Valid,
    Missing,
    Changed(MasterSource),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BindingRole {
    Mold,
    Background,
    Element,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorObject {
    pub page_id: String,
    pub layer_id: String,
    pub object_id: String,
    pub dimensions: Size,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SourceObservation {
    Missing,
    Present(MasterSource, Vec<EditorObject>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BindingStatus {
    Valid,
    Missing,
    Changed(EditorObject),
    Ambiguous(usize),
    SourceMissing,
    SourceChanged,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InvalidatedDeps {
    pub areas: bool,
    pub preview: bool,
    pub preflight: bool,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub id: BindingId,
    pub size: SizeKey,
    pub role: BindingRole,
    pub object: EditorObject,
    pub status: BindingStatus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MasterRelinkOutcome {
    /// Candidate file has the exact same content fingerprint (`SHA-256`); saved reference updated safely.
    SameContentRelinked {
        previous_reference: String,
        updated_reference: String,
        fingerprint: String,
    },
    /// Candidate file has a different content fingerprint (even with the same filename in another path).
    /// Silent substitution is refused: master stays unchanged under `MasterStatus::Changed`, dependent
    /// bindings/areas/previews/preflight are invalidated, and explicit confirmation + revalidation is required.
    DifferentContentBlocked {
        expected_fingerprint: String,
        observed_fingerprint: String,
        candidate: MasterSource,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingError {
    SessionNotReady(SessionState),
    MissingCapability(&'static str),
    EmptyField,
    InvalidSize,
    MasterNotSet,
    MasterMissing,
    MasterChanged,
    NoPendingMasterUpdate,
    DuplicateBinding,
    BindingNotFound,
    InvalidBinding,
    AmbiguousRoleQuery,
    UnresolvedIssues,
    Overflow,
    InvalidSnapshot,
}

/// Pure serializable snapshot of per-piece [`Bindings`] (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct BindingsSnapshot {
    pub master: Option<MasterSource>,
    pub master_status: MasterStatus,
    pub items: Vec<Binding>,
    pub invalidated: InvalidatedDeps,
    pub next_id: BindingId,
}

/// Per-piece master source, editor object bindings, and invalidation state (MOD-03, MOD-04).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bindings {
    master: Option<MasterSource>,
    master_status: MasterStatus,
    items: Vec<Binding>,
    invalidated: InvalidatedDeps,
    next_id: BindingId,
}

impl Bindings {
    pub(crate) fn require_revalidation(&mut self) {
        if self.master.is_some() {
            self.master_status = MasterStatus::Unverified;
            self.invalidate(self.invalidated.revision);
        }
    }
    pub fn master(&self) -> Option<&MasterSource> {
        self.master.as_ref()
    }
    pub fn master_status(&self) -> &MasterStatus {
        &self.master_status
    }
    pub fn all(&self) -> &[Binding] {
        &self.items
    }
    pub fn snapshot(&self) -> BindingsSnapshot {
        BindingsSnapshot {
            master: self.master.clone(),
            master_status: self.master_status.clone(),
            items: self.items.clone(),
            invalidated: self.invalidated,
            next_id: self.next_id,
        }
    }

    /// Reconstructs [`Bindings`] from a persisted snapshot after verifying invariants (D01).
    pub fn restore(snapshot: BindingsSnapshot) -> Result<Self, BindingError> {
        match (&snapshot.master, &snapshot.master_status) {
            (None, MasterStatus::Unset) => {
                if !snapshot.items.is_empty() {
                    return Err(BindingError::InvalidSnapshot);
                }
            }
            (None, _) => return Err(BindingError::InvalidSnapshot),
            (Some(src), MasterStatus::Unset) => {
                validate_master(src)?;
                return Err(BindingError::InvalidSnapshot);
            }
            (Some(src), MasterStatus::Changed(other)) => {
                validate_master(src)?;
                validate_master(other)?;
                if other == src {
                    return Err(BindingError::InvalidSnapshot);
                }
            }
            (Some(src), _) => {
                validate_master(src)?;
            }
        }

        let mut seen_ids = std::collections::HashSet::new();
        let mut restored = Self {
            master: snapshot.master,
            master_status: snapshot.master_status,
            items: Vec::with_capacity(snapshot.items.len()),
            invalidated: snapshot.invalidated,
            next_id: snapshot.next_id,
        };
        for item in snapshot.items {
            if item.id.0 == 0 || item.id > restored.next_id || !seen_ids.insert(item.id) {
                return Err(BindingError::InvalidSnapshot);
            }
            if item.size.group.as_str().trim().is_empty()
                || item.size.group.as_str().trim() != item.size.group.as_str()
                || item.size.size.as_str().trim().is_empty()
                || item.size.size.as_str().trim() != item.size.size.as_str()
            {
                return Err(BindingError::EmptyField);
            }
            validate_object(&item.object)?;
            match &item.status {
                BindingStatus::Changed(other) => validate_object(other)?,
                BindingStatus::Ambiguous(count) if *count < 2 => {
                    return Err(BindingError::InvalidSnapshot);
                }
                BindingStatus::SourceMissing if restored.master_status != MasterStatus::Missing => {
                    return Err(BindingError::InvalidSnapshot);
                }
                _ => {}
            }
            if restored.master_status == MasterStatus::Missing
                && item.status != BindingStatus::SourceMissing
            {
                return Err(BindingError::InvalidSnapshot);
            }
            if restored.has_dup(&item.size, item.role, &item.object, 0) {
                return Err(BindingError::DuplicateBinding);
            }
            restored.items.push(item);
        }

        // Unresolved master or binding issues cannot coexist with cleared invalidation flags.
        let has_unresolved = restored.master.is_some()
            && (restored.master_status != MasterStatus::Valid
                || restored
                    .items
                    .iter()
                    .any(|b| b.status != BindingStatus::Valid));
        if has_unresolved
            && !(restored.invalidated.areas
                && restored.invalidated.preview
                && restored.invalidated.preflight)
        {
            return Err(BindingError::InvalidSnapshot);
        }

        Ok(restored)
    }
    pub fn invalidated(&self) -> InvalidatedDeps {
        self.invalidated
    }
    pub fn pending(&self) -> Vec<&Binding> {
        let bad = self.master_status != MasterStatus::Valid;
        self.items
            .iter()
            .filter(|b| bad || b.status != BindingStatus::Valid)
            .collect()
    }

    pub fn set_master(&mut self, s: &EditorSession, src: MasterSource) -> Result<(), BindingError> {
        s.validate(false, false)?;
        validate_master(&src)?;
        if self.master.as_ref() == Some(&src) && self.master_status == MasterStatus::Valid {
            return Ok(());
        }
        let rev = inc(self.invalidated.revision)?;
        (self.master, self.master_status) = (Some(src), MasterStatus::Valid);
        if self.items.is_empty() {
            self.invalidated.revision = rev;
        } else {
            self.items
                .iter_mut()
                .for_each(|b| b.status = BindingStatus::SourceChanged);
            self.invalidate(rev);
        }
        Ok(())
    }

    pub fn bind(
        &mut self,
        s: &EditorSession,
        size: SizeKey,
        role: BindingRole,
        object: EditorObject,
    ) -> Result<BindingId, BindingError> {
        s.validate(true, true)?;
        self.check_master(false)?;
        validate_object(&object)?;
        if self.has_dup(&size, role, &object, 0) {
            return Err(BindingError::DuplicateBinding);
        }
        let (id, rev) = (self.next_id.next()?, inc(self.invalidated.revision)?);
        self.next_id = id;
        self.items.push(Binding {
            id,
            size,
            role,
            object,
            status: BindingStatus::Valid,
        });
        self.invalidate(rev);
        Ok(id)
    }

    pub fn reconcile(
        &mut self,
        s: &EditorSession,
        obs: SourceObservation,
    ) -> Result<(), BindingError> {
        s.validate(false, true)?;
        let cur = self.master.as_ref().ok_or(BindingError::MasterNotSet)?;
        let (new_master, statuses) = match obs {
            SourceObservation::Missing => (
                MasterStatus::Missing,
                vec![BindingStatus::SourceMissing; self.items.len()],
            ),
            SourceObservation::Present(master, objects) => {
                validate_master(&master)?;
                objects.iter().try_for_each(validate_object)?;
                let st = if &master == cur {
                    MasterStatus::Valid
                } else {
                    MasterStatus::Changed(master)
                };
                let list: Result<Vec<_>, _> =
                    self.items.iter().map(|b| classify(b, &objects)).collect();
                (st, list?)
            }
        };
        let dirty = new_master != MasterStatus::Valid
            || new_master != self.master_status
            || self
                .items
                .iter()
                .zip(&statuses)
                .any(|(b, st)| *st != BindingStatus::Valid || *st != b.status);
        if dirty {
            self.invalidate(inc(self.invalidated.revision)?);
        }
        self.master_status = new_master;
        self.items
            .iter_mut()
            .zip(statuses)
            .for_each(|(b, st)| b.status = st);
        Ok(())
    }

    pub fn confirm_master_update(&mut self, s: &EditorSession) -> Result<(), BindingError> {
        s.validate(false, false)?;
        let MasterStatus::Changed(obs) = &self.master_status else {
            return Err(BindingError::NoPendingMasterUpdate);
        };
        let rev = inc(self.invalidated.revision)?;
        (self.master, self.master_status) = (Some(obs.clone()), MasterStatus::Valid);
        self.invalidate(rev);
        Ok(())
    }

    /// Relinks a moved or missing master source strictly by content fingerprint (`MOD-04`, `D01`).
    ///
    /// Note: callers operating on a [`crate::art::Piece`] should call
    /// [`crate::art::Piece::relink_master_candidate`] instead so any `Origin::BaseGrading`
    /// graded pattern master references stay synchronized with `bindings.master()`.
    ///
    /// Never trusts filename alone:
    /// - If `candidate.fingerprint` matches the linked master bit-for-bit, updates only the stored
    ///   path reference safely. When `master_status` was already `Valid`, bindings and approval state
    ///   stay intact; when previously `Missing` or `Changed` with bindings present, transitions to
    ///   `MasterStatus::Unverified` so bindings are verified in the editor before production.
    /// - If `candidate.fingerprint` differs, refuses silent replacement: keeps the original `master`
    ///   intact, flags `MasterStatus::Changed(candidate)`, marks every binding `SourceChanged`, and
    ///   invalidates dependent areas, previews, and preflight.
    pub fn relink_master_candidate(
        &mut self,
        candidate: MasterSource,
    ) -> Result<MasterRelinkOutcome, BindingError> {
        validate_master(&candidate)?;
        let Some(current) = self.master.clone() else {
            return Err(BindingError::MasterNotSet);
        };

        if candidate.fingerprint == current.fingerprint {
            let needs_rev_bump = matches!(
                self.master_status,
                MasterStatus::Missing | MasterStatus::Changed(_)
            );
            let next_rev = if needs_rev_bump {
                Some(inc(self.invalidated.revision)?)
            } else {
                None
            };

            let updated_reference = candidate.reference;
            let fingerprint = current.fingerprint;
            self.master = Some(MasterSource {
                reference: updated_reference.clone(),
                fingerprint: fingerprint.clone(),
            });

            if let Some(rev) = next_rev {
                if self.items.is_empty() {
                    self.master_status = MasterStatus::Valid;
                    self.invalidated.revision = rev;
                } else {
                    self.master_status = MasterStatus::Unverified;
                    for item in &mut self.items {
                        if item.status == BindingStatus::SourceMissing {
                            item.status = BindingStatus::SourceChanged;
                        }
                    }
                    self.invalidate(rev);
                }
            }

            return Ok(MasterRelinkOutcome::SameContentRelinked {
                previous_reference: current.reference,
                updated_reference,
                fingerprint,
            });
        }

        let rev = inc(self.invalidated.revision)?;
        self.master_status = MasterStatus::Changed(candidate.clone());
        for item in &mut self.items {
            item.status = BindingStatus::SourceChanged;
        }
        self.invalidate(rev);
        Ok(MasterRelinkOutcome::DifferentContentBlocked {
            expected_fingerprint: current.fingerprint,
            observed_fingerprint: candidate.fingerprint.clone(),
            candidate,
        })
    }

    pub fn rebind(
        &mut self,
        s: &EditorSession,
        id: BindingId,
        replacement: Option<EditorObject>,
    ) -> Result<(), BindingError> {
        let idx = self
            .items
            .iter()
            .position(|b| b.id == id)
            .ok_or(BindingError::BindingNotFound)?;
        let Some(object) = replacement else {
            return Ok(());
        };
        s.validate(true, true)?;
        self.check_master(true)?;
        validate_object(&object)?;
        if self.has_dup(&self.items[idx].size, self.items[idx].role, &object, id.0) {
            return Err(BindingError::DuplicateBinding);
        }
        let rev = inc(self.invalidated.revision)?;
        (self.items[idx].object, self.items[idx].status) = (object, BindingStatus::Valid);
        self.invalidate(rev);
        Ok(())
    }

    pub fn valid_binding(
        &self,
        size: &SizeKey,
        role: BindingRole,
    ) -> Result<&Binding, BindingError> {
        self.check_master(false)?;
        let mut iter = self
            .items
            .iter()
            .filter(|b| &b.size == size && b.role == role);
        let first = iter.next().ok_or(BindingError::BindingNotFound)?;
        if iter.next().is_some() {
            return Err(BindingError::AmbiguousRoleQuery);
        }
        match first.status {
            BindingStatus::Valid => Ok(first),
            BindingStatus::SourceMissing => Err(BindingError::MasterMissing),
            BindingStatus::SourceChanged => Err(BindingError::MasterChanged),
            _ => Err(BindingError::InvalidBinding),
        }
    }

    pub fn valid_bindings(&self, size: &SizeKey, role: BindingRole) -> Vec<&Binding> {
        if self.master_status != MasterStatus::Valid {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|b| &b.size == size && b.role == role && b.status == BindingStatus::Valid)
            .collect()
    }

    pub fn clear_review(&mut self) -> Result<(), BindingError> {
        if self.master_status != MasterStatus::Valid || !self.pending().is_empty() {
            return Err(BindingError::UnresolvedIssues);
        }
        self.invalidated = InvalidatedDeps {
            revision: self.invalidated.revision,
            ..Default::default()
        };
        Ok(())
    }

    fn check_master(&self, allow_changed: bool) -> Result<(), BindingError> {
        match self.master_status {
            MasterStatus::Unset => Err(BindingError::MasterNotSet),
            MasterStatus::Unverified => Err(BindingError::UnresolvedIssues),
            MasterStatus::Missing => Err(BindingError::MasterMissing),
            MasterStatus::Changed(_) if !allow_changed => Err(BindingError::MasterChanged),
            MasterStatus::Valid | MasterStatus::Changed(_) => Ok(()),
        }
    }

    fn has_dup(&self, sz: &SizeKey, role: BindingRole, o: &EditorObject, skip: u64) -> bool {
        self.items.iter().any(|b| {
            b.id.0 != skip
                && &b.size == sz
                && b.role == role
                && (role != BindingRole::Element || same_location(&b.object, o))
        })
    }

    fn invalidate(&mut self, revision: u64) {
        self.invalidated = InvalidatedDeps {
            areas: true,
            preview: true,
            preflight: true,
            revision,
        };
    }
}

fn inc(v: u64) -> Result<u64, BindingError> {
    v.checked_add(1).ok_or(BindingError::Overflow)
}

fn same_location(a: &EditorObject, b: &EditorObject) -> bool {
    a.page_id == b.page_id && a.layer_id == b.layer_id && a.object_id == b.object_id
}

fn validate_master(src: &MasterSource) -> Result<(), BindingError> {
    if src.reference.trim().is_empty() || src.fingerprint.trim().is_empty() {
        return Err(BindingError::EmptyField);
    }
    Ok(())
}

fn validate_object(o: &EditorObject) -> Result<(), BindingError> {
    if [o.page_id.trim(), o.layer_id.trim(), o.object_id.trim()].contains(&"") {
        return Err(BindingError::EmptyField);
    }
    let s = o.dimensions;
    let finite = s.is_valid() && s.width.is_finite() && s.height.is_finite();
    if !finite || s.width <= 0.0 || s.height <= 0.0 {
        return Err(BindingError::InvalidSize);
    }
    Ok(())
}

fn classify(b: &Binding, objects: &[EditorObject]) -> Result<BindingStatus, BindingError> {
    let (mut exact, mut exact_n, mut by_id, mut id_n) = (None, 0usize, None, 0usize);
    for obj in objects {
        if same_location(&b.object, obj) {
            exact = Some(obj);
            exact_n = exact_n.checked_add(1).ok_or(BindingError::Overflow)?;
        }
        if b.object.object_id == obj.object_id {
            by_id = Some(obj);
            id_n = id_n.checked_add(1).ok_or(BindingError::Overflow)?;
        }
    }
    if exact_n > 1 {
        return Ok(BindingStatus::Ambiguous(exact_n));
    }
    if let Some(obj) = exact {
        let same = (b.object.dimensions.width - obj.dimensions.width).abs() <= SIZE_EPSILON_MM
            && (b.object.dimensions.height - obj.dimensions.height).abs() <= SIZE_EPSILON_MM;
        return Ok(if same {
            BindingStatus::Valid
        } else {
            BindingStatus::Changed(obj.clone())
        });
    }
    if id_n > 1 {
        return Ok(BindingStatus::Ambiguous(id_n));
    }
    Ok(by_id.map_or(BindingStatus::Missing, |o| {
        BindingStatus::Changed(o.clone())
    }))
}
