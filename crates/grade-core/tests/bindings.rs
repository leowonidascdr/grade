use BindingError as E;
use BindingRole::*;
use grade_core::{
    art::SizeKey,
    bindings::*,
    geometry::Size,
    sizing::{SizeGroupId, SizeId},
};
fn key() -> SizeKey {
    SizeKey {
        group: SizeGroupId::new("g"),
        size: SizeId::new("m"),
    }
}
fn session() -> EditorSession {
    EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: false,
    }
}
fn source(fp: &str) -> MasterSource {
    MasterSource {
        reference: "master.tdraw".into(),
        fingerprint: fp.into(),
    }
}
fn obj(id: &str) -> EditorObject {
    EditorObject {
        page_id: "p".into(),
        layer_id: "L".into(),
        object_id: id.into(),
        dimensions: Size::new(500., 700.),
    }
}
#[test]
fn requires_capabilities_unique_roles_and_valid_geometry() {
    let mut b = Bindings::default();
    let s = session();
    assert_eq!(b.bind(&s, key(), Mold, obj("m")), Err(E::MasterNotSet));
    assert_eq!(
        b.set_master(&EditorSession::default(), source("a")),
        Err(E::SessionNotReady(SessionState::Disconnected))
    );
    assert_eq!(
        b.set_master(
            &EditorSession {
                state: SessionState::Simulated,
                ..s
            },
            source("a")
        ),
        Err(E::SessionNotReady(SessionState::Simulated))
    );
    assert_eq!(b.set_master(&s, source("")), Err(E::EmptyField));
    b.set_master(&s, source("a")).unwrap();
    assert_eq!(
        b.bind(&EditorSession { select: false, ..s }, key(), Mold, obj("m")),
        Err(E::MissingCapability("select"))
    );
    assert_eq!(b.bind(&s, key(), Mold, obj("")), Err(E::EmptyField));
    for v in [f64::NAN, f64::INFINITY, 0., -1.] {
        let mut bad = obj("m");
        bad.dimensions.width = v;
        assert_eq!(b.bind(&s, key(), Mold, bad), Err(E::InvalidSize));
    }
    let id = b.bind(&s, key(), Mold, obj("m")).unwrap();
    assert_eq!(b.valid_binding(&key(), Mold).unwrap().id, id);
    assert_eq!(
        b.bind(&s, key(), Mold, obj("second")),
        Err(E::DuplicateBinding)
    );
    b.bind(&s, key(), Element, obj("crest")).unwrap();
    b.bind(&s, key(), Element, obj("number")).unwrap();
    assert_eq!(
        b.bind(&s, key(), Element, obj("number")),
        Err(E::DuplicateBinding)
    );
    assert_eq!(b.valid_binding(&key(), Element), Err(E::AmbiguousRoleQuery));
    assert_eq!(b.valid_bindings(&key(), Element).len(), 2);
    assert_eq!(BindingId(u64::MAX).next(), Err(E::Overflow));
}
#[test]
fn missing_and_changed_sources_require_explicit_confirmation() {
    let s = session();
    let mut b = Bindings::default();
    b.set_master(&s, source("a")).unwrap();
    b.bind(&s, key(), Mold, obj("m")).unwrap();
    b.clear_review().unwrap();
    b.reconcile(&s, SourceObservation::Missing).unwrap();
    assert_eq!(b.valid_binding(&key(), Mold), Err(E::MasterMissing));
    assert_eq!(b.clear_review(), Err(E::UnresolvedIssues));
    b.reconcile(&s, SourceObservation::Present(source("b"), vec![obj("m")]))
        .unwrap();
    assert_eq!(b.valid_binding(&key(), Mold), Err(E::MasterChanged));
    assert_eq!(b.master(), Some(&source("a")));
    b.confirm_master_update(&s).unwrap();
    let inv = b.invalidated();
    assert!(inv.areas && inv.preview && inv.preflight);
    assert_eq!(b.valid_binding(&key(), Mold).unwrap().object, obj("m"));
}
#[test]
fn ambiguous_missing_or_moved_objects_never_rebind_automatically() {
    let s = session();
    let mut b = Bindings::default();
    b.set_master(&s, source("a")).unwrap();
    let id = b.bind(&s, key(), Background, obj("bg")).unwrap();
    let mut moved = obj("bg");
    moved.layer_id = "L2".into();
    let mut resized = obj("bg");
    resized.dimensions.width = 700.;
    for (objects, status) in [
        (vec![obj("other")], BindingStatus::Missing),
        (vec![obj("bg"), obj("bg")], BindingStatus::Ambiguous(2)),
        (vec![resized.clone()], BindingStatus::Changed(resized)),
        (vec![moved.clone()], BindingStatus::Changed(moved.clone())),
    ] {
        b.reconcile(&s, SourceObservation::Present(source("a"), objects))
            .unwrap();
        assert_eq!(b.pending()[0].status, status);
        b.rebind(&s, id, None).unwrap();
        assert_eq!(b.all()[0].object, obj("bg"));
        assert_eq!(b.valid_binding(&key(), Background), Err(E::InvalidBinding));
    }
    let mut invalid = moved.clone();
    invalid.dimensions.height = f64::NAN;
    let before = b.clone();
    assert_eq!(
        b.reconcile(&s, SourceObservation::Present(source("a"), vec![invalid])),
        Err(E::InvalidSize)
    );
    assert_eq!(before, b);
    b.rebind(&s, id, Some(moved.clone())).unwrap();
    assert_eq!(b.valid_binding(&key(), Background).unwrap().object, moved);
}
