use grade_art_source::fingerprint;
use std::fs;

#[test]
fn detects_same_length_edits_and_missing_masters() {
    let path = std::env::temp_dir().join(format!("grade-test-master-{}", std::process::id()));
    let file = fs::File::create_new(&path).unwrap();
    drop(file);
    fs::write(&path, b"abc").unwrap();
    let before = fingerprint(&path).unwrap().unwrap();
    assert_eq!(
        before,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    fs::write(&path, b"xyz").unwrap();
    assert_ne!(fingerprint(&path).unwrap().unwrap(), before);
    fs::remove_file(&path).unwrap();
    assert_eq!(fingerprint(&path).unwrap(), None);
    assert!(fingerprint(path.parent().unwrap()).is_err());
}

#[test]
fn disk_observations_invalidate_the_piece_until_confirmed() {
    use grade_art_source::observe;
    use grade_core::bindings::*;
    let path = std::env::temp_dir().join(format!("grade-observe-{}", std::process::id()));
    let file = fs::File::create_new(&path).unwrap();
    drop(file);
    let s = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        bounds: true,
        ..Default::default()
    };
    let mut b = Bindings::default();
    let SourceObservation::Present(source, _) = observe(&path, vec![]).unwrap() else {
        panic!("missing master");
    };
    b.set_master(&s, source).unwrap();
    fs::write(&path, b"new artwork").unwrap();
    b.reconcile(&s, observe(&path, vec![]).unwrap()).unwrap();
    assert!(matches!(b.master_status(), MasterStatus::Changed(_)));
    b.confirm_master_update(&s).unwrap();
    fs::remove_file(&path).unwrap();
    b.reconcile(&s, observe(&path, vec![]).unwrap()).unwrap();
    assert_eq!(b.master_status(), &MasterStatus::Missing);
}
