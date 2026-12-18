use std::collections::BTreeSet;

use grade_core::{
    approval::{AdaptationMode, ApprovalBook, ApprovalError, PreviewEvidence, RenderedPieceState},
    art::{Layout, Operation, Origin, SizeKey},
    bindings::{BindingRole, EditorObject, EditorSession, MasterSource, SessionState},
    catalog::Catalog,
    fidelity::{
        AppliedConversion, ColorConversionPolicy, ColorConversionRequest, ColorModel,
        CrossEditorEquivalence, DocumentFidelityProfile, EditorReferenceEvidence, EffectFeature,
        EffectSupport, EquivalenceUnverifiedReason, EquivalenceViolation, FidelityContext,
        FidelityFindingCode, FidelitySeverity, FidelityStatus, IccColorSpace, IccProfileInfo,
        OutputFormatCapabilities, SpotInkInfo, TransparencyFeature, TransparencyFeatureKind,
        VisualComparisonMetrics, VisualTolerancePolicy, VisualTolerances,
        evaluate_cross_editor_equivalence, evaluate_output_fidelity, evaluate_preview_fidelity,
    },
    geometry::{Align, Insets, Point, Size},
    import::SpreadsheetWorkbook,
    project::ProjectDraft,
};

fn sample_cmyk_profile_with_icc() -> DocumentFidelityProfile {
    let mut colors = BTreeSet::new();
    colors.insert(ColorModel::Cmyk);
    colors.insert(ColorModel::Rgb);
    DocumentFidelityProfile {
        color_models: colors,
        icc_profiles: vec![IccProfileInfo {
            name: "Coated FOGRA39".into(),
            color_space: IccColorSpace::Cmyk,
            sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            valid: true,
        }],
        spot_inks: Vec::new(),
        transparencies: vec![
            TransparencyFeature {
                object_id: Some("bg-layer".into()),
                kind: TransparencyFeatureKind::UniformOpacity,
            },
            TransparencyFeature {
                object_id: Some("badge-shadow".into()),
                kind: TransparencyFeatureKind::BlendMode("multiply".into()),
            },
        ],
        effects: vec![EffectFeature {
            object_id: Some("badge-shadow".into()),
            kind: "drop_shadow".into(),
            support: EffectSupport::PreservedLive,
        }],
    }
}

fn pdf_x4_caps() -> OutputFormatCapabilities {
    OutputFormatCapabilities {
        format_name: "pdf".into(),
        preserves_cmyk: true,
        preserves_spot: true,
        preserves_lab: false,
        preserves_icc_profile: true,
        preserves_transparency: true,
        preserves_opacity_mask: true,
        preserves_group_isolation: true,
        preserves_overprint: true,
        preserves_lenses: false,
        preserves_blend_if: false,
        supported_blend_modes: Some(
            [
                "normal",
                "multiply",
                "screen",
                "overlay",
                "darken",
                "lighten",
                "color-dodge",
                "color-burn",
                "hard-light",
                "soft-light",
                "difference",
                "exclusion",
                "hue",
                "saturation",
                "color",
                "luminosity",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ),
        flattens_transparency: false,
        forces_rgb: false,
        forces_cmyk: false,
    }
}

fn svg_caps() -> OutputFormatCapabilities {
    OutputFormatCapabilities {
        format_name: "svg".into(),
        preserves_cmyk: false,
        preserves_spot: false,
        preserves_lab: false,
        preserves_icc_profile: false,
        preserves_transparency: true,
        preserves_opacity_mask: true,
        preserves_group_isolation: false,
        preserves_overprint: false,
        preserves_lenses: false,
        preserves_blend_if: false,
        supported_blend_modes: Some(
            [
                "normal",
                "multiply",
                "screen",
                "overlay",
                "darken",
                "lighten",
                "color-dodge",
                "color-burn",
                "hard-light",
                "soft-light",
                "difference",
                "exclusion",
                "hue",
                "saturation",
                "color",
                "luminosity",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ),
        flattens_transparency: false,
        forces_rgb: true,
        forces_cmyk: false,
    }
}

fn pdf_x1a_caps() -> OutputFormatCapabilities {
    OutputFormatCapabilities {
        format_name: "pdf/x-1a".into(),
        preserves_cmyk: true,
        preserves_spot: true,
        preserves_lab: false,
        preserves_icc_profile: true,
        preserves_transparency: false,
        preserves_opacity_mask: false,
        preserves_group_isolation: false,
        preserves_overprint: true,
        preserves_lenses: true,
        preserves_blend_if: false,
        supported_blend_modes: None,
        flattens_transparency: true,
        forces_rgb: false,
        forces_cmyk: true,
    }
}

#[test]
fn d05_preserves_colors_and_icc_by_default_and_blocks_implicit_conversion() {
    let profile = sample_cmyk_profile_with_icc();

    let ok_pdf =
        evaluate_output_fidelity(&profile, &pdf_x4_caps(), &ColorConversionPolicy::default());
    assert_eq!(ok_pdf.status, FidelityStatus::Preserved);
    assert!(ok_pdf.icc_preserved);
    assert!(!ok_pdf.is_blocked());
    assert!(ok_pdf.applied_conversions.is_empty());
    assert_eq!(
        ok_pdf.equivalence,
        CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::SingleEditorOnly)
    );

    let blocked_svg = evaluate_output_fidelity(
        &profile,
        &svg_caps(),
        &ColorConversionPolicy::PreserveOriginal,
    );
    assert_eq!(blocked_svg.status, FidelityStatus::Blocked);
    assert!(!blocked_svg.icc_preserved);
    assert!(blocked_svg.is_blocked());
    assert!(blocked_svg.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking
            && f.code == FidelityFindingCode::ImplicitColorConversion
    }));
    assert!(blocked_svg.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking && f.code == FidelityFindingCode::IccProfileDropped
    }));

    let blocked_x1a = evaluate_output_fidelity(
        &profile,
        &pdf_x1a_caps(),
        &ColorConversionPolicy::PreserveOriginal,
    );
    assert_eq!(blocked_x1a.status, FidelityStatus::Blocked);
    assert!(blocked_x1a.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking
            && f.code == FidelityFindingCode::ImplicitColorConversion
    }));
    assert!(blocked_x1a.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking
            && f.code == FidelityFindingCode::TransparencyFlatteningBlocked
    }));
}

#[test]
fn d05_explicit_conversion_requires_reason_and_granular_authorizations() {
    let mut profile = sample_cmyk_profile_with_icc();
    profile.color_models.insert(ColorModel::Spot);
    profile.spot_inks.push(SpotInkInfo {
        name: "CutContour".into(),
        cmyk_fallback: [0.0, 1.0, 0.0, 0.0],
    });

    // Empty reason is rejected.
    let invalid = evaluate_output_fidelity(
        &profile,
        &svg_caps(),
        &ColorConversionPolicy::ExplicitConversion(ColorConversionRequest {
            target_color_space: Some(ColorModel::Rgb),
            allow_icc_drop: true,
            allow_spot_fallback: true,
            allow_transparency_flattening: false,
            allow_overprint_drop: false,
            reason: "   ".into(),
        }),
    );
    assert_eq!(invalid.status, FidelityStatus::Blocked);
    assert!(invalid.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking
            && f.code == FidelityFindingCode::InvalidConversionRequest
    }));

    // Allowing RGB conversion alone must still block ICC drop and spot fallback.
    let partial = evaluate_output_fidelity(
        &profile,
        &svg_caps(),
        &ColorConversionPolicy::ExplicitConversion(ColorConversionRequest {
            target_color_space: Some(ColorModel::Rgb),
            allow_icc_drop: false,
            allow_spot_fallback: false,
            allow_transparency_flattening: false,
            allow_overprint_drop: false,
            reason: "Client approved web SVG".into(),
        }),
    );
    assert_eq!(partial.status, FidelityStatus::Blocked);
    assert!(partial.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking && f.code == FidelityFindingCode::IccProfileDropped
    }));
    assert!(partial.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking && f.code == FidelityFindingCode::SpotInkDropped
    }));

    // Authorizing all three explicitly succeeds and audits every conversion.
    let approved = evaluate_output_fidelity(
        &profile,
        &svg_caps(),
        &ColorConversionPolicy::ExplicitConversion(ColorConversionRequest {
            target_color_space: Some(ColorModel::Rgb),
            allow_icc_drop: true,
            allow_spot_fallback: true,
            allow_transparency_flattening: false,
            allow_overprint_drop: false,
            reason: "Client approved sRGB SVG proof".into(),
        }),
    );
    assert_eq!(approved.status, FidelityStatus::ConvertedExplicitly);
    assert!(!approved.icc_preserved);
    assert!(!approved.is_blocked());
    assert!(
        approved
            .applied_conversions
            .contains(&AppliedConversion::ColorSpaceConverted {
                to: ColorModel::Rgb,
            })
    );
    assert!(
        approved
            .applied_conversions
            .contains(&AppliedConversion::IccProfileDropped)
    );
    assert!(
        approved
            .applied_conversions
            .contains(&AppliedConversion::SpotInkFallbackToProcess)
    );
}

#[test]
fn d05_blocks_invalid_icc_and_unprepared_effects_in_preview_and_output() {
    let mut profile = sample_cmyk_profile_with_icc();
    profile.icc_profiles[0].valid = false;
    profile.effects.push(EffectFeature {
        object_id: Some("crest-blur".into()),
        kind: "sharpen".into(),
        support: EffectSupport::UnpreparedOrStaleRaster,
    });

    let preview = evaluate_preview_fidelity(&profile);
    assert_eq!(preview.context, FidelityContext::Preview);
    assert_eq!(preview.status, FidelityStatus::Blocked);
    assert!(preview.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking && f.code == FidelityFindingCode::InvalidIccProfile
    }));
    assert!(preview.findings.iter().any(|f| {
        f.severity == FidelitySeverity::Blocking
            && f.code == FidelityFindingCode::UnpreparedOrStaleEffect
            && f.object_id.as_deref() == Some("crest-blur")
    }));

    // Even explicit conversion cannot bypass a corrupted ICC profile or broken bitmap effect.
    let output = evaluate_output_fidelity(
        &profile,
        &svg_caps(),
        &ColorConversionPolicy::ExplicitConversion(ColorConversionRequest {
            target_color_space: Some(ColorModel::Rgb),
            allow_icc_drop: true,
            allow_spot_fallback: true,
            allow_transparency_flattening: true,
            allow_overprint_drop: true,
            reason: "Try override".into(),
        }),
    );
    assert_eq!(output.status, FidelityStatus::Blocked);
    assert!(output.findings.iter().any(|f| {
        f.code == FidelityFindingCode::InvalidIccProfile && f.severity == FidelitySeverity::Blocking
    }));
    assert!(output.findings.iter().any(|f| {
        f.code == FidelityFindingCode::UnpreparedOrStaleEffect
            && f.severity == FidelitySeverity::Blocking
    }));
}

#[test]
fn d05_flags_incompatible_lenses_blend_modes_opacity_masks_and_overprint() {
    let mut colors = BTreeSet::new();
    colors.insert(ColorModel::Rgb);
    let profile = DocumentFidelityProfile {
        color_models: colors,
        icc_profiles: Vec::new(),
        spot_inks: Vec::new(),
        transparencies: vec![
            TransparencyFeature {
                object_id: Some("shape-xor".into()),
                kind: TransparencyFeatureKind::BlendMode("xor".into()),
            },
            TransparencyFeature {
                object_id: Some("shape-op".into()),
                kind: TransparencyFeatureKind::Overprint,
            },
            TransparencyFeature {
                object_id: Some("shape-mask".into()),
                kind: TransparencyFeatureKind::OpacityMask,
            },
        ],
        effects: vec![EffectFeature {
            object_id: Some("shape-lens".into()),
            kind: "lens:magnify".into(),
            support: EffectSupport::PreservedLive,
        }],
    };

    let mut target = svg_caps();
    target.preserves_opacity_mask = false;

    let report =
        evaluate_output_fidelity(&profile, &target, &ColorConversionPolicy::PreserveOriginal);
    assert_eq!(report.status, FidelityStatus::Blocked);
    assert!(report.findings.iter().any(|f| {
        f.code == FidelityFindingCode::IncompatibleBlendMode
            && f.object_id.as_deref() == Some("shape-xor")
    }));
    assert!(report.findings.iter().any(|f| {
        f.code == FidelityFindingCode::IncompatibleTransparency
            && f.object_id.as_deref() == Some("shape-op")
    }));
    assert!(report.findings.iter().any(|f| {
        f.code == FidelityFindingCode::IncompatibleTransparency
            && f.object_id.as_deref() == Some("shape-mask")
    }));
    assert!(report.findings.iter().any(|f| {
        f.code == FidelityFindingCode::IncompatibleEffect
            && f.object_id.as_deref() == Some("shape-lens")
    }));
}

#[test]
fn acceptance_l_never_presumes_cross_editor_equivalence_without_approved_tolerances() {
    let tracedraw_ref = EditorReferenceEvidence {
        editor_name: "TraceDraw".into(),
        engine_version: "0.60.0".into(),
        operation: "clip_to_mold".into(),
        capability_available: true,
        capability_note: None,
        icc_preserved: true,
        output_dimensions_mm: Some(Size::new(580.0, 840.0)),
        pixel_dimensions: Some((580, 840)),
        fidelity_blocked: false,
    };
    let corel_ref = EditorReferenceEvidence {
        editor_name: "CorelDRAW".into(),
        engine_version: "2024".into(),
        operation: "clip_to_mold".into(),
        capability_available: true,
        capability_note: None,
        icc_preserved: true,
        output_dimensions_mm: Some(Size::new(580.0, 840.0)),
        pixel_dimensions: Some((580, 840)),
        fidelity_blocked: false,
    };
    let metrics = VisualComparisonMetrics {
        compared_pixels: 487_200,
        differing_pixels: 120,
        mean_delta_e00: 0.15,
        max_delta_e00: 0.90,
        max_rgb_channel_diff: 2,
        max_alpha_diff: 0,
    };

    // Under D05 default (Unapproved tolerances), equivalence MUST remain Unverified even with low ΔE00.
    let unapproved = evaluate_cross_editor_equivalence(
        &corel_ref,
        &tracedraw_ref,
        Some(metrics),
        &VisualTolerancePolicy::Unapproved,
    );
    assert_eq!(
        unapproved,
        CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::TolerancesNotApproved {
            measured: Some(metrics),
        })
    );

    // Invalid tolerance definitions must be rejected.
    assert!(VisualTolerances::new(-0.1, 0.5, 2, 0, "D05-2026").is_err());
    assert!(VisualTolerances::new(f64::NAN, 0.5, 2, 0, "D05-2026").is_err());
    assert!(VisualTolerances::new(2.0, 0.5, 2, 0, "   ").is_err());
    let approved_tol = VisualTolerances::new(2.0, 0.5, 4, 1, "D05-LAB-2026").unwrap();

    // Same editor compared against itself is NEVER cross-editor equivalence.
    let same_editor = evaluate_cross_editor_equivalence(
        &tracedraw_ref,
        &tracedraw_ref,
        Some(metrics),
        &VisualTolerancePolicy::Approved(approved_tol.clone()),
    );
    assert_eq!(
        same_editor,
        CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::SameEditorOnly)
    );

    // Plugin without clip capability blocks with clear unavailability reason (Acceptance L).
    let no_clip = EditorReferenceEvidence {
        capability_available: false,
        capability_note: Some("clip_to_mold not supported by this connector".into()),
        ..corel_ref.clone()
    };
    let unavailable = evaluate_cross_editor_equivalence(
        &no_clip,
        &tracedraw_ref,
        None,
        &VisualTolerancePolicy::Approved(approved_tol.clone()),
    );
    assert!(matches!(
        unavailable,
        CrossEditorEquivalence::CapabilityUnavailable {
            ref editor,
            ref operation,
            ..
        } if editor == "CorelDRAW" && operation == "clip_to_mold"
    ));

    // With approved tolerances and two distinct editors within bounds -> Equivalent.
    let equivalent = evaluate_cross_editor_equivalence(
        &corel_ref,
        &tracedraw_ref,
        Some(metrics),
        &VisualTolerancePolicy::Approved(approved_tol.clone()),
    );
    assert!(matches!(
        equivalent,
        CrossEditorEquivalence::Equivalent {
            ref reference_editor,
            ref candidate_editor,
            ref tolerance_ref,
            ..
        } if reference_editor == "CorelDRAW"
            && candidate_editor == "TraceDraw"
            && tolerance_ref == "D05-LAB-2026"
    ));

    // Exceeding ΔE00 or dropping ICC profile -> Divergent with explicit violations.
    let bad_metrics = VisualComparisonMetrics {
        max_delta_e00: 3.4,
        max_rgb_channel_diff: 12,
        ..metrics
    };
    let dropped_icc = EditorReferenceEvidence {
        icc_preserved: false,
        ..tracedraw_ref
    };
    let divergent = evaluate_cross_editor_equivalence(
        &corel_ref,
        &dropped_icc,
        Some(bad_metrics),
        &VisualTolerancePolicy::Approved(approved_tol),
    );
    match divergent {
        CrossEditorEquivalence::Divergent { violations, .. } => {
            assert!(
                violations
                    .iter()
                    .any(|v| matches!(v, EquivalenceViolation::IccPreservationMismatch))
            );
            assert!(
                violations
                    .iter()
                    .any(|v| matches!(v, EquivalenceViolation::MaxDeltaE00Exceeded { .. }))
            );
            assert!(
                violations
                    .iter()
                    .any(|v| matches!(v, EquivalenceViolation::MaxRgbChannelDiffExceeded { .. }))
            );
        }
        other => panic!("expected Divergent, got {other:?}"),
    }
}

#[test]
fn d05_approval_book_binds_preview_fidelity_and_blocks_failed_fidelity() {
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Fidelidade D05").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;JOAO;10",
    )
    .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records[0]
        .clone();
    let rec = project.record(&row).unwrap();
    let size_key = SizeKey {
        group: rec.group_id.clone().unwrap(),
        size: rec.size_id.clone().unwrap(),
    };
    let session = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    let art = project.artwork_mut(&shirt).unwrap();
    let piece = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    {
        let p = art.piece_mut(piece).unwrap();
        p.set_rectangle(size_key.clone(), Size::new(500.0, 700.0))
            .unwrap();
        p.layouts.insert(
            size_key.clone(),
            Layout {
                bleed: Insets::default(),
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: Point::default(),
            },
        );
        p.bindings
            .set_master(
                &session,
                MasterSource {
                    reference: "mestre.tdraw".into(),
                    fingerprint: "rev-1".into(),
                },
            )
            .unwrap();
        p.bindings
            .bind(
                &session,
                size_key,
                BindingRole::Background,
                EditorObject {
                    page_id: "1".into(),
                    layer_id: "1".into(),
                    object_id: "bg-uid".into(),
                    dimensions: Size::new(500.0, 700.0),
                },
            )
            .unwrap();
    }

    let rendered_state = RenderedPieceState::capture(&project, &catalog, &row, piece).unwrap();
    let evidence = PreviewEvidence {
        project_id: project.id().clone(),
        record_id: row.clone(),
        piece_id: piece,
        rendered_state,
        adaptation: Some(AdaptationMode::Full {
            origin: Point::default(),
        }),
        master_sha256: "rev-1".into(),
        composition_sha256: "comp-1".into(),
        preview_sha256: "png-1".into(),
        dpi: 96.0,
        text_decisions: Vec::new(),
    };

    let mut book = ApprovalBook::new();

    // Blocked preview fidelity (e.g. invalid ICC) MUST prevent approval.
    let mut bad_doc = sample_cmyk_profile_with_icc();
    bad_doc.icc_profiles[0].valid = false;
    let bad_report = evaluate_preview_fidelity(&bad_doc);
    let err = book
        .approve_piece_with_fidelity(&project, &catalog, evidence.clone(), bad_report)
        .unwrap_err();
    assert!(matches!(err, ApprovalError::FidelityBlocked(_)));

    // Output fidelity report cannot be substituted for preview fidelity.
    let out_report = evaluate_output_fidelity(
        &sample_cmyk_profile_with_icc(),
        &pdf_x4_caps(),
        &ColorConversionPolicy::PreserveOriginal,
    );
    let err_ctx = book
        .approve_piece_with_fidelity(&project, &catalog, evidence.clone(), out_report)
        .unwrap_err();
    assert!(matches!(err_ctx, ApprovalError::InvalidEvidence));

    // Clean preview fidelity approves and preserves the unverified cross-editor status.
    let ok_report = evaluate_preview_fidelity(&sample_cmyk_profile_with_icc());
    let key = book
        .approve_piece_with_fidelity(&project, &catalog, evidence, ok_report)
        .unwrap();
    let stored = book
        .approved_fidelity(&project, &catalog, &key.record_id, key.piece_id)
        .expect("stored fidelity report");
    assert_eq!(stored.status, FidelityStatus::Preserved);
    assert_eq!(
        stored.equivalence,
        CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::SingleEditorOnly)
    );

    // Mutating master invalidates the approval so approved_fidelity MUST return None (VAL-03).
    project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(piece)
        .unwrap()
        .bindings
        .set_master(
            &session,
            MasterSource {
                reference: "mestre.tdraw".into(),
                fingerprint: "rev-2-corrupt".into(),
            },
        )
        .unwrap();
    assert!(
        book.approved_fidelity(&project, &catalog, &key.record_id, key.piece_id)
            .is_none()
    );
}

#[test]
fn d05_regression_covers_cmyk_flag_registration_lab_group_isolation_blend_if_and_metric_invariants()
{
    // 1. preserves_cmyk: false without forces_rgb must still block CMYK.
    let mut cmyk_only = DocumentFidelityProfile::default();
    cmyk_only.color_models.insert(ColorModel::Cmyk);
    let mut no_cmyk_caps = pdf_x4_caps();
    no_cmyk_caps.preserves_cmyk = false;
    let r = evaluate_output_fidelity(
        &cmyk_only,
        &no_cmyk_caps,
        &ColorConversionPolicy::PreserveOriginal,
    );
    assert_eq!(r.status, FidelityStatus::Blocked);
    assert!(
        r.findings
            .iter()
            .any(|f| f.code == FidelityFindingCode::ImplicitColorConversion)
    );

    // 2. ColorModel::Registration and ColorModel::Other must never silently pass SVG/RGB.
    let mut reg_doc = DocumentFidelityProfile::default();
    reg_doc.color_models.insert(ColorModel::Registration);
    let reg_svg = evaluate_output_fidelity(
        &reg_doc,
        &svg_caps(),
        &ColorConversionPolicy::PreserveOriginal,
    );
    assert_eq!(reg_svg.status, FidelityStatus::Blocked);
    assert!(
        reg_svg
            .findings
            .iter()
            .any(|f| f.code == FidelityFindingCode::SpotInkDropped)
    );

    // 3. ColorModel::Lab on PDF/X-4 rejects ExplicitConversion targeting Lab (must target Rgb).
    let mut lab_doc = DocumentFidelityProfile::default();
    lab_doc.color_models.insert(ColorModel::Lab);
    let bad_lab = evaluate_output_fidelity(
        &lab_doc,
        &pdf_x4_caps(),
        &ColorConversionPolicy::ExplicitConversion(ColorConversionRequest {
            target_color_space: Some(ColorModel::Lab),
            allow_icc_drop: false,
            allow_spot_fallback: false,
            allow_transparency_flattening: false,
            allow_overprint_drop: false,
            reason: "invalid lab target".into(),
        }),
    );
    assert_eq!(bad_lab.status, FidelityStatus::Blocked);

    // 4. GroupIsolationOrKnockout and BlendIf blocked when unsupported; mixed-case blend mode normalized.
    let mut fx_doc = DocumentFidelityProfile::default();
    fx_doc.color_models.insert(ColorModel::Rgb);
    fx_doc.transparencies.push(TransparencyFeature {
        object_id: Some("grp".into()),
        kind: TransparencyFeatureKind::GroupIsolationOrKnockout,
    });
    fx_doc.transparencies.push(TransparencyFeature {
        object_id: Some("mul".into()),
        kind: TransparencyFeatureKind::BlendMode("Multiply".into()),
    });
    fx_doc.effects.push(EffectFeature {
        object_id: Some("bif".into()),
        kind: "blend_if".into(),
        support: EffectSupport::PreservedLive,
    });
    let mut caps = svg_caps();
    caps.supported_blend_modes = Some(["MULTIPLY"].into_iter().map(str::to_owned).collect());
    let fx_rep = evaluate_output_fidelity(&fx_doc, &caps, &ColorConversionPolicy::PreserveOriginal);
    assert_eq!(fx_rep.status, FidelityStatus::Blocked);
    assert!(
        !fx_rep
            .findings
            .iter()
            .any(|f| f.code == FidelityFindingCode::IncompatibleBlendMode),
        "case-insensitive blend mode match must accept Multiply vs MULTIPLY"
    );
    assert!(
        fx_rep
            .findings
            .iter()
            .any(|f| f.code == FidelityFindingCode::IncompatibleTransparency
                && f.object_id.as_deref() == Some("grp"))
    );
    assert!(
        fx_rep
            .findings
            .iter()
            .any(|f| f.code == FidelityFindingCode::IncompatibleEffect
                && f.object_id.as_deref() == Some("bif"))
    );

    // 5. VisualComparisonMetrics rejects impossible combinations & Equivalence rejects missing/0x0 dims.
    let impossible_zero = VisualComparisonMetrics {
        compared_pixels: 100,
        differing_pixels: 0,
        mean_delta_e00: 0.0,
        max_delta_e00: 5.0,
        max_rgb_channel_diff: 0,
        max_alpha_diff: 0,
    };
    assert!(!impossible_zero.is_valid());
    let impossible_diff = VisualComparisonMetrics {
        compared_pixels: 100,
        differing_pixels: 1,
        mean_delta_e00: 0.0,
        max_delta_e00: 0.0,
        max_rgb_channel_diff: 0,
        max_alpha_diff: 0,
    };
    assert!(!impossible_diff.is_valid());

    let tol = VisualTolerances::new(2.0, 0.5, 4, 1, "D05-REG").unwrap();
    let valid_metrics = VisualComparisonMetrics {
        compared_pixels: 16,
        differing_pixels: 0,
        mean_delta_e00: 0.0,
        max_delta_e00: 0.0,
        max_rgb_channel_diff: 0,
        max_alpha_diff: 0,
    };
    let ref_ed = EditorReferenceEvidence {
        editor_name: "CorelDRAW".into(),
        engine_version: "2024".into(),
        operation: "clip_to_mold".into(),
        capability_available: true,
        capability_note: None,
        icc_preserved: true,
        output_dimensions_mm: None,
        pixel_dimensions: Some((4, 4)),
        fidelity_blocked: false,
    };
    let cand_ed = EditorReferenceEvidence {
        editor_name: "TraceDraw".into(),
        engine_version: "0.60.0".into(),
        operation: "clip_to_mold".into(),
        capability_available: true,
        capability_note: None,
        icc_preserved: true,
        output_dimensions_mm: Some(Size::new(100.0, 100.0)),
        pixel_dimensions: Some((4, 4)),
        fidelity_blocked: false,
    };
    match evaluate_cross_editor_equivalence(
        &ref_ed,
        &cand_ed,
        Some(valid_metrics),
        &VisualTolerancePolicy::Approved(tol.clone()),
    ) {
        CrossEditorEquivalence::Divergent { violations, .. } => {
            assert!(
                violations
                    .iter()
                    .any(|v| matches!(v, EquivalenceViolation::PhysicalDimensionsMismatch))
            );
        }
        other => panic!("missing physical dimensions must diverge, got {other:?}"),
    }

    let empty_name = EditorReferenceEvidence {
        editor_name: "   ".into(),
        ..ref_ed
    };
    assert_eq!(
        evaluate_cross_editor_equivalence(
            &empty_name,
            &cand_ed,
            Some(valid_metrics),
            &VisualTolerancePolicy::Approved(tol),
        ),
        CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::MissingOrInvalidMetrics)
    );
}
