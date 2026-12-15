use std::collections::HashMap;
use std::num::NonZeroU64;

use grade_core::art::SizeKey;
use grade_core::elements::*;
use grade_core::geometry::{Align, Insets, Point, Rect, Size};
use grade_core::records::{ProductionRecord, RecordId};
use grade_core::sizing::{SizeGroupId, SizeId};

fn pt(x: f64, y: f64) -> Point {
    Point { x, y }
}
fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        origin: pt(x, y),
        size: Size { width, height },
    }
}
fn key(g: &str, s: &str) -> SizeKey {
    SizeKey {
        group: SizeGroupId::new(g),
        size: SizeId::new(s),
    }
}
fn obj(id: &str, p: Option<&str>, kind: ObjectKind, bounds: Rect) -> SceneObject {
    SceneObject {
        id: id.into(),
        parent_id: p.map(str::to_owned),
        kind,
        bounds,
    }
}
fn place(anchor: &str, align_x: Align, align_y: Align, insets: Insets) -> PlacementRule {
    PlacementRule {
        anchor_id: anchor.into(),
        align_x,
        align_y,
        offset: pt(0.0, 0.0),
        insets,
    }
}
fn ctx(scale: f64, tx: f64) -> TransformContext {
    TransformContext {
        target_size: key("p", "G"),
        global: GlobalTransform {
            scale,
            translation: pt(tx, 0.0),
        },
        anchors: HashMap::new(),
        references_mm: HashMap::new(),
    }
}
fn approx(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-4, "expected {b}, got {a}");
}
fn rec(id: &str, name: Option<&str>, number: Option<&str>) -> ProductionRecord {
    ProductionRecord {
        id: RecordId::new(id),
        garment_id: None,
        source_garment: None,
        group_id: None,
        source_group: None,
        size_id: None,
        source_size: None,
        variation_id: None,
        source_variation: None,
        name: name.map(str::to_owned),
        number: number.map(str::to_owned),
        quantity: NonZeroU64::new(1),
        source_quantity: None,
    }
}
fn var_rule(field: VariableField, policy: OverflowPolicy, min_h: f64, font: &str) -> ElementRule {
    ElementRule::Variable(VariableRule {
        field,
        font_family: font.into(),
        height_mm: 50.0,
        min_height_mm: min_h,
        tracking_mm: 2.0,
        min_tracking_mm: Some(0.0),
        max_width_mm: 200.0,
        align: Align::Center,
        uppercase: true,
        overflow_policy: policy,
        placement: None,
    })
}

#[test]
fn ele_01_02_protected_base_art_and_adaptive() {
    let mut set = ElementSet::default();
    let zero_ins = Insets {
        left: 0.0,
        right: 0.0,
        top: 0.0,
        bottom: 0.0,
    };
    let zone_ins = Insets {
        left: 10.0,
        right: 10.0,
        top: 20.0,
        bottom: 20.0,
    };
    set.set_rule(
        "crest",
        ElementRule::Protected {
            size: FixedSize::WidthMm(80.0),
            placement: Some(place("chest", Align::Center, Align::Center, zero_ins)),
        },
    )
    .unwrap();
    let hyb = AdaptiveSizing::Proportional {
        reference_id: "chest_w".into(),
        by_height: false,
        ratio: 0.5,
        min_mm: Some(80.0),
        max_mm: Some(140.0),
    };
    set.set_rule(
        "stripe",
        ElementRule::Adaptive {
            sizing: hyb,
            placement: Some(place("zone", Align::Start, Align::End, zone_ins)),
        },
    )
    .unwrap();
    let tbl = HashMap::from([(key("p", "M"), FixedSize::HeightMm(50.0))]);
    set.set_rule(
        "tag",
        ElementRule::Adaptive {
            sizing: AdaptiveSizing::SizeTable(tbl),
            placement: None,
        },
    )
    .unwrap();
    assert!(set.is_base_art("bg") && !set.is_base_art("crest"));

    let objs = [
        obj("bg", None, ObjectKind::Vector, rect(0.0, 0.0, 500.0, 700.0)),
        obj(
            "crest",
            None,
            ObjectKind::Vector,
            rect(100.0, 450.0, 40.0, 50.0),
        ),
        obj(
            "stripe",
            None,
            ObjectKind::Vector,
            rect(0.0, 0.0, 100.0, 50.0),
        ),
        obj("tag", None, ObjectKind::Vector, rect(0.0, 0.0, 20.0, 10.0)),
    ];
    let mut c = ctx(1.2, -10.0);
    c.anchors
        .insert("chest".into(), AnchorTarget::Point(pt(200.0, 600.0)));
    c.anchors.insert(
        "zone".into(),
        AnchorTarget::Area(rect(100.0, 400.0, 200.0, 200.0)),
    );
    c.references_mm.insert("chest_w".into(), 400.0);
    let plan = set.plan_transforms(&objs, &c).unwrap();
    let get = |id| {
        plan.transforms
            .iter()
            .find(|t| t.object_id == id)
            .unwrap()
            .target_bounds
    };
    approx(get("bg").size.width, 600.0);
    let (cr, st) = (get("crest"), get("stripe"));
    approx(cr.size.width, 80.0);
    approx(cr.size.height, 100.0);
    approx(cr.origin.x, 160.0);
    approx(st.size.width, 140.0);
    approx(st.origin.y, 510.0);
    assert!(plan.alerts.contains(&ElementAlert::MissingSizeTableEntry {
        object_id: "tag".into(),
        size: key("p", "G")
    }));
}

#[test]
fn cob_03_and_acceptance_n_groups_and_flattened_raster() {
    let mut set = ElementSet::default();
    let fixed = ElementRule::Protected {
        size: FixedSize::WidthMm(80.0),
        placement: None,
    };
    set.set_rule_many(["crest_g", "badge_g", "badge_c", "flat"], fixed)
        .unwrap();
    let objs = [
        obj(
            "root",
            None,
            ObjectKind::Group,
            rect(0.0, 0.0, 500.0, 700.0),
        ),
        obj(
            "bg_g",
            Some("root"),
            ObjectKind::Group,
            rect(0.0, 0.0, 500.0, 700.0),
        ),
        obj(
            "bg_c",
            Some("bg_g"),
            ObjectKind::Vector,
            rect(0.0, 0.0, 500.0, 700.0),
        ),
        obj(
            "crest_g",
            Some("root"),
            ObjectKind::Group,
            rect(100.0, 400.0, 80.0, 80.0),
        ),
        obj(
            "crest_c",
            Some("crest_g"),
            ObjectKind::Vector,
            rect(120.0, 420.0, 20.0, 20.0),
        ),
        obj(
            "badge_g",
            Some("root"),
            ObjectKind::Group,
            rect(300.0, 400.0, 80.0, 80.0),
        ),
        obj(
            "badge_c",
            Some("badge_g"),
            ObjectKind::Vector,
            rect(310.0, 410.0, 40.0, 40.0),
        ),
        obj(
            "flat",
            Some("root"),
            ObjectKind::FlattenedRaster,
            rect(0.0, 0.0, 500.0, 700.0),
        ),
    ];
    let plan = set.plan_transforms(&objs, &ctx(1.2, 0.0)).unwrap();
    let ids: Vec<&str> = plan
        .transforms
        .iter()
        .map(|t| t.object_id.as_str())
        .collect();
    assert_eq!(ids, ["bg_g", "crest_g", "badge_g"]);
    assert!(plan.alerts.contains(&ElementAlert::NestedRuleConflict {
        ancestor_id: "badge_g".into(),
        object_id: "badge_c".into()
    }));
    assert!(
        plan.alerts
            .contains(&ElementAlert::FlattenedRasterNotSeparable {
                object_id: "flat".into()
            })
    );
}

#[test]
fn ele_03_04_acceptance_h_personalization_and_long_name() {
    let mut set = ElementSet::default();
    set.set_rule(
        "num",
        var_rule(
            VariableField::Number,
            OverflowPolicy::Block,
            50.0,
            "Athletic",
        ),
    )
    .unwrap();
    set.set_rule(
        "fit",
        var_rule(
            VariableField::Name,
            OverflowPolicy::FitWithinLimits,
            30.0,
            "Athletic",
        ),
    )
    .unwrap();
    set.set_rule(
        "warn",
        var_rule(
            VariableField::Name,
            OverflowPolicy::WarnAndReview,
            30.0,
            "Athletic",
        ),
    )
    .unwrap();
    set.set_rule(
        "miss_f",
        var_rule(VariableField::Name, OverflowPolicy::Block, 30.0, "Unknown"),
    )
    .unwrap();
    let objs = [
        obj("num", None, ObjectKind::Text, rect(0.0, 0.0, 100.0, 120.0)),
        obj("fit", None, ObjectKind::Text, rect(0.0, 0.0, 200.0, 50.0)),
        obj("warn", None, ObjectKind::Text, rect(0.0, 0.0, 200.0, 50.0)),
        obj(
            "miss_f",
            None,
            ObjectKind::Text,
            rect(0.0, 0.0, 200.0, 50.0),
        ),
    ];
    let metrics = |font: &str, text: &str, h: f64, t: f64| -> Option<f64> {
        let n = text.chars().count() as f64;
        (font == "Athletic").then(|| n * (h * 0.5) + (n - 1.0).max(0.0) * t)
    };
    let mut r1 = set
        .resolve_personalization(&objs, &rec("r1", Some("João Silva"), Some("07")), metrics)
        .unwrap();
    assert_eq!(
        r1.iter()
            .find(|x| x.object_id == "num")
            .unwrap()
            .text
            .as_deref(),
        Some("07")
    );
    assert_eq!(
        r1.iter().find(|x| x.object_id == "miss_f").unwrap().status,
        TextFitStatus::MissingFont
    );
    let fit = r1.iter_mut().find(|x| x.object_id == "fit").unwrap();
    assert_eq!(
        (fit.text.as_deref(), fit.status),
        (Some("JOÃO SILVA"), TextFitStatus::AdjustedNeedsPreview)
    );
    assert!(
        fit.applied_height_mm >= 30.0
            && fit.measured_width_mm.unwrap() <= 200.0
            && !fit.is_ready_for_approval()
    );
    fit.approve_preview().unwrap();
    assert!(fit.is_ready_for_approval());
    assert_eq!(
        r1.iter().find(|x| x.object_id == "warn").unwrap().status,
        TextFitStatus::OverflowWarning
    );

    let mut r2 = set
        .resolve_personalization(
            &objs,
            &rec("r2", Some("Alexandro Konstantinos Sobrenome"), None),
            metrics,
        )
        .unwrap();
    assert_eq!(
        r2.iter().find(|x| x.object_id == "num").unwrap().status,
        TextFitStatus::EmptyField
    );
    let blk = r2.iter_mut().find(|x| x.object_id == "fit").unwrap();
    assert_eq!(
        (blk.status, blk.approve_preview()),
        (
            TextFitStatus::BlockedOverflow,
            Err(ElementError::CannotApproveBlocked)
        )
    );
    approx(blk.applied_height_mm, 30.0);
}

#[test]
fn rejects_nan_overflow_cycles_and_invalid_metrics() {
    let mut set = ElementSet::default();
    assert_eq!(
        set.set_rule(
            "x",
            ElementRule::Protected {
                size: FixedSize::WidthMm(f64::NAN),
                placement: None
            }
        ),
        Err(ElementError::InvalidGeometry)
    );
    assert_eq!(
        set.set_rule(
            "x",
            var_rule(VariableField::Name, OverflowPolicy::Block, 60.0, "F")
        ),
        Err(ElementError::InvalidRule)
    );
    let cyc = [
        obj(
            "a",
            Some("b"),
            ObjectKind::Group,
            rect(0.0, 0.0, 10.0, 10.0),
        ),
        obj(
            "b",
            Some("a"),
            ObjectKind::Group,
            rect(0.0, 0.0, 10.0, 10.0),
        ),
    ];
    assert_eq!(
        set.plan_transforms(&cyc, &ctx(10.0, 0.0)),
        Err(ElementError::HierarchyCycle)
    );
    let big = [obj(
        "big",
        None,
        ObjectKind::Vector,
        rect(0.0, 0.0, f64::MAX / 2.0, 10.0),
    )];
    assert_eq!(
        set.plan_transforms(&big, &ctx(10.0, 0.0)),
        Err(ElementError::NumericOverflow)
    );
    set.set_rule(
        "t",
        var_rule(VariableField::Name, OverflowPolicy::Block, 20.0, "F"),
    )
    .unwrap();
    let txt = [obj("t", None, ObjectKind::Text, rect(0.0, 0.0, 50.0, 20.0))];
    assert_eq!(
        set.resolve_personalization(&txt, &rec("r", Some("Ana"), None), |_, _, _, _| Some(
            f64::NAN
        )),
        Err(ElementError::InvalidFontMetric)
    );
}

#[test]
fn missing_protected_objects_and_displaced_logos_need_review() {
    let mut set = ElementSet::default();
    let mut placement = place("chest", Align::Center, Align::Center, Insets::default());
    placement.offset.x = 11.;
    set.set_rule_many(
        ["crest", "sponsor"],
        ElementRule::Protected {
            size: FixedSize::WidthMm(80.),
            placement: Some(placement),
        },
    )
    .unwrap();
    let mut c = ctx(1., 0.);
    c.anchors
        .insert("chest".into(), AnchorTarget::Area(rect(0., 0., 100., 100.)));
    let plan = set
        .plan_transforms(
            &[obj(
                "crest",
                None,
                ObjectKind::Vector,
                rect(0., 0., 40., 40.),
            )],
            &c,
        )
        .unwrap();
    assert!(plan.alerts.contains(&ElementAlert::UsableAreaConflict {
        object_id: "crest".into(),
        anchor_id: "chest".into()
    }));
    assert!(plan.alerts.contains(&ElementAlert::MissingObject {
        object_id: "sponsor".into()
    }));
}
