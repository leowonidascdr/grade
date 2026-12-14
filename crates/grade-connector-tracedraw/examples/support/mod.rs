use std::{fs, path::Path};
use tracedraw_core::document::{ParagraphStyle, Shape, ShapeKind, TextAlign, TextSpan};
use tracedraw_core::{Color, Command as TdCommand, Document, Engine, Fill, Point, Rect, Size};

pub fn build_garment_fixture(
    path: &Path,
    title: &str,
    width_mm: f64,
    height_mm: f64,
    pattern_count: usize,
) -> Result<(usize, u64), String> {
    let doc = Document::new(title, Size::new(width_mm, height_mm));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut commands = Vec::with_capacity(pattern_count + 5);

    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, width_mm - 10.0, height_mm - 10.0),
            radius: 2.0,
            corners: None,
        },
    );
    mold.name = Some("mold_front".to_string());
    mold.fill = Fill::Solid(Color::rgb8(24, 64, 140));
    commands.push(TdCommand::AddShape { layer, shape: mold });

    let mut stripe = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(5.0, height_mm * 0.35, width_mm - 5.0, height_mm * 0.55),
            radius: 0.0,
            corners: None,
        },
    );
    stripe.name = Some("stripe_bg".to_string());
    stripe.fill = Fill::Solid(Color::rgb8(196, 36, 48));
    commands.push(TdCommand::AddShape {
        layer,
        shape: stripe,
    });

    let mut pattern_children = Vec::with_capacity(pattern_count);
    let cols = ((pattern_count as f64).sqrt().ceil() as usize).max(1);
    let cell_w = (width_mm - 30.0) / (cols as f64);
    let cell_h = (height_mm - 30.0) / (cols as f64);
    for idx in 0..pattern_count {
        let col = (idx % cols) as f64;
        let row = (idx / cols) as f64;
        let x0 = 15.0 + col * cell_w;
        let y0 = 15.0 + row * cell_h;
        let mut cell = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Rect {
                rect: Rect::new(x0, y0, x0 + cell_w * 0.7, y0 + cell_h * 0.7),
                radius: 0.5,
                corners: None,
            },
        );
        let r = ((idx * 37) % 220 + 20) as u8;
        let g = ((idx * 73) % 220 + 20) as u8;
        let b = ((idx * 19) % 220 + 20) as u8;
        cell.fill = Fill::Solid(Color::rgb8(r, g, b));
        pattern_children.push(cell);
    }
    if !pattern_children.is_empty() {
        let mut group = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Group {
                children: pattern_children,
            },
        );
        group.name = Some("pattern_group".to_string());
        commands.push(TdCommand::AddShape {
            layer,
            shape: group,
        });
    }

    let mut name_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("ATLETA", "Arial", 20.0)],
            origin: Point::new(width_mm * 0.2, height_mm * 0.65),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    name_text.name = Some("player_name".to_string());
    name_text.fill = Fill::Solid(Color::WHITE);
    commands.push(TdCommand::AddShape {
        layer,
        shape: name_text,
    });

    let mut num_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("000", "Arial", 32.0)],
            origin: Point::new(width_mm * 0.35, height_mm * 0.35),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    num_text.name = Some("player_number".to_string());
    num_text.fill = Fill::Solid(Color::WHITE);
    commands.push(TdCommand::AddShape {
        layer,
        shape: num_text,
    });

    engine
        .run_batch("build_fixture", &commands)
        .map_err(|e| format!("build fixture {title}: {e}"))?;
    tracedraw_io::save_native(engine.document(), path)
        .map_err(|e| format!("save fixture {title}: {e}"))?;

    let bytes = fs::metadata(path)
        .map_err(|e| format!("stat fixture {title}: {e}"))?
        .len();
    let total_objects = pattern_count + if pattern_count > 0 { 5 } else { 4 };
    Ok((total_objects, bytes))
}
