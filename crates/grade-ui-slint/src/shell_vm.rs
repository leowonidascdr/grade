#![forbid(unsafe_code)]
//! View-model coordinator for the UI-01 Global Shell.
//!
//! Keeps all navigation guards, explainable lock notices, theme/motion updates, and
//! overlay transitions in Rust, leaving `.slint` strictly as reactive projection.

use slint::ComponentHandle;

use crate::{
    ActiveStage, AppBridge, DemandConfirmKind, MainWindow, MotionProfile, StatusPopoverKind,
    ThemeMode, Tokens, UtilityView,
};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Explains why technical stages 2–4 remain locked until a project has at least one sized record (`PRJ-03`).
pub const TECHNICAL_STAGE_LOCK_REASON: &str = "Adicione ao menos 1 registro com tamanho na etapa Demanda para liberar Peças e Regras, Conferência e Produção (PRJ-03).";

/// Explains why technical stages 2–4 remain locked when no project is currently open (`PRJ-03`).
pub const TECHNICAL_STAGE_LOCK_NO_PROJECT_REASON: &str = "Crie ou abra um projeto em Projetos e adicione ao menos 1 registro com tamanho na etapa Demanda para liberar Peças e Regras, Conferência e Produção (PRJ-03).";

/// Wires all `AppBridge` user intents to Rust handlers and initializes default shell copy.
pub fn bind_shell_callbacks(window: &MainWindow) {
    let bridge = window.global::<AppBridge>();
    bridge.set_app_version(APP_VERSION.into());
    bridge.set_technical_stage_lock_reason(TECHNICAL_STAGE_LOCK_REASON.into());
    apply_utility_copy(&bridge, UtilityView::Projects);

    let weak = window.as_weak();
    bridge.on_request_navigate_stage(move |stage| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let bridge = window.global::<AppBridge>();
        let had_popover = bridge.get_status_popover() != StatusPopoverKind::None;
        bridge.set_status_popover(StatusPopoverKind::None);
        if stage != ActiveStage::Demand && !bridge.get_technical_stages_unlocked() {
            let title = format!("Etapa bloqueada: {}", stage_label(stage));
            let reason = bridge.get_technical_stage_lock_reason();
            let reason_str = if reason.is_empty() {
                TECHNICAL_STAGE_LOCK_REASON.into()
            } else {
                reason
            };
            bridge.set_stage_notice_title(title.into());
            bridge.set_stage_notice_message(reason_str);
            if had_popover {
                window.invoke_restore_window_focus();
            }
            return;
        }
        let leaving_editor = bridge.get_active_utility() == UtilityView::Editor;
        bridge.set_active_utility(UtilityView::None);
        bridge.set_active_stage(stage);
        clear_notice(&bridge);
        apply_stage_copy(&bridge, stage);
        if leaving_editor || had_popover {
            window.invoke_restore_window_focus();
        }
    });

    let weak = window.as_weak();
    bridge.on_request_open_utility(move |view| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let bridge = window.global::<AppBridge>();
        let prev_utility = bridge.get_active_utility();
        let had_popover = bridge.get_status_popover() != StatusPopoverKind::None;
        bridge.set_status_popover(StatusPopoverKind::None);
        bridge.set_active_utility(view);
        clear_notice(&bridge);
        apply_utility_copy(&bridge, view);
        if had_popover || (prev_utility == UtilityView::Editor) != (view == UtilityView::Editor) {
            window.invoke_restore_window_focus();
        }
    });

    let weak = window.as_weak();
    bridge.on_request_dismiss_notice(move || {
        if let Some(window) = weak.upgrade() {
            clear_notice(&window.global::<AppBridge>());
        }
    });

    let weak = window.as_weak();
    bridge.on_request_toggle_drawer(move || {
        if let Some(window) = weak.upgrade() {
            let bridge = window.global::<AppBridge>();
            let had_popover = bridge.get_status_popover() != StatusPopoverKind::None;
            let opening = !bridge.get_drawer_open();
            if opening {
                bridge.set_status_popover(StatusPopoverKind::None);
            }
            bridge.set_drawer_open(opening);
            if had_popover || !opening {
                window.invoke_restore_window_focus();
            }
        }
    });

    let weak = window.as_weak();
    bridge.on_request_close_drawer(move || {
        if let Some(window) = weak.upgrade() {
            window.global::<AppBridge>().set_drawer_open(false);
        }
    });

    let weak = window.as_weak();
    bridge.on_request_open_about(move || {
        if let Some(window) = weak.upgrade() {
            let bridge = window.global::<AppBridge>();
            if any_modal_open(&bridge) {
                return;
            }
            bridge.set_status_popover(StatusPopoverKind::None);
            bridge.set_about_dialog_open(true);
        }
    });

    let weak = window.as_weak();
    bridge.on_request_close_about(move || {
        if let Some(window) = weak.upgrade() {
            window.global::<AppBridge>().set_about_dialog_open(false);
        }
    });

    let weak = window.as_weak();
    bridge.on_request_set_theme(move |mode: ThemeMode| {
        if let Some(window) = weak.upgrade() {
            window.global::<Tokens>().set_theme_mode(mode);
        }
    });

    let weak = window.as_weak();
    bridge.on_request_set_motion(move |profile: MotionProfile| {
        if let Some(window) = weak.upgrade() {
            window.global::<Tokens>().set_motion_profile(profile);
        }
    });

    let weak = window.as_weak();
    bridge.on_request_blocked_explanation(move |title, reason| {
        if let Some(window) = weak.upgrade() {
            let bridge = window.global::<AppBridge>();
            bridge.set_stage_notice_title(title);
            bridge.set_stage_notice_message(reason);
        }
    });
}

pub(crate) fn any_modal_open(bridge: &AppBridge<'_>) -> bool {
    bridge.get_about_dialog_open()
        || bridge.get_new_project_dialog_open()
        || bridge.get_rename_project_dialog_open()
        || bridge.get_delete_project_dialog_open()
        || bridge.get_catalog_delete_dialog_open()
        || bridge.get_import_dialog_open()
        || bridge.get_demand_add_garment_open()
        || bridge.get_demand_add_variation_open()
        || bridge.get_demand_confirm_kind() != DemandConfirmKind::None
}

pub(crate) fn clear_notice(bridge: &AppBridge<'_>) {
    bridge.set_stage_notice_title("".into());
    bridge.set_stage_notice_message("".into());
}

fn stage_label(stage: ActiveStage) -> &'static str {
    match stage {
        ActiveStage::Demand => "Demanda",
        ActiveStage::Pieces => "Peças e Regras",
        ActiveStage::Conference => "Conferência",
        ActiveStage::Production => "Produção",
    }
}

pub(crate) fn apply_stage_copy(bridge: &AppBridge<'_>, stage: ActiveStage) {
    let (title, subtitle) = match stage {
        ActiveStage::Demand => (
            "Etapa 1 · Demanda",
            "Edite registros por vestimenta em lista virtualizada, associe conjuntos importados em lote (LIS-02), gerencie variações do projeto (LIS-04) e acompanhe a demanda (TAM-04).",
        ),
        ActiveStage::Pieces => (
            "Etapa 2 · Peças e Regras",
            "Configuração geométrica, cobertura, áreas e personalização entram nos cartões UI-08 a UI-10.",
        ),
        ActiveStage::Conference => (
            "Etapa 3 · Conferência",
            "Prévia contextual, pré-voo e autorização de produção entram no cartão UI-11.",
        ),
        ActiveStage::Production => (
            "Etapa 4 · Produção",
            "Perfil de saída, fila virtualizada e reconciliação pós-queda entram nos cartões UI-12 a UI-14.",
        ),
    };
    bridge.set_view_title(title.into());
    bridge.set_view_subtitle(subtitle.into());
}

pub(crate) fn apply_utility_copy(bridge: &AppBridge<'_>, view: UtilityView) {
    let (title, subtitle) = match view {
        UtilityView::None => {
            apply_stage_copy(bridge, bridge.get_active_stage());
            return;
        }
        UtilityView::Projects => (
            "Projetos",
            "Abra um projeto salvo, busque por nome ou crie uma nova estrutura inicial (PRJ-01 / PRJ-02).",
        ),
        UtilityView::Catalog => (
            "Catálogo de Vestimentas",
            "Navegue por nível, busque com preservação de ancestrais, edite em rascunho reversível e proteja exclusões definitivas (CAT-01–07).",
        ),
        UtilityView::Measures => (
            "Tamanhos e Medidas",
            "Grupos de tamanhos, dimensões físicas e cálculo proporcional entram no cartão UI-07.",
        ),
        UtilityView::Models => (
            "Biblioteca de Modelos",
            "Revisões versionadas e consulta de modelos entram nos cartões UI-08 e UI-16.",
        ),
        UtilityView::Editor => (
            "Editor e Diagnóstico",
            "Conecte o worker isolado do TraceDraw (prioridade oficial), consulte capacidades negociadas e gerencie o Modo Simulação (PLG-01 / PLG-04).",
        ),
        UtilityView::Preferences => (
            "Preferências e Sobre",
            "Configure tema e perfil de movimento em tempo real ou consulte a atribuição oficial do Slint.",
        ),
    };
    bridge.set_view_title(title.into());
    bridge.set_view_subtitle(subtitle.into());
}
