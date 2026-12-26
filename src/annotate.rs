//! Legacy viewer paint and system-font adapters. Geometry and export live in the core.

use std::sync::LazyLock;

use desknote_core::annotate;
pub use desknote_core::annotate::{ShapeKind, Tool, encode_png, erase_annotations};
use eframe::egui::{
    Color32, CornerRadius, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, vec2,
};
use image::RgbaImage;

pub type Annotation = annotate::Annotation<Pos2, Color32>;

fn screen(rect: Rect, point: Pos2) -> Pos2 {
    rect.min + vec2(point.x * rect.width(), point.y * rect.height())
}

pub fn paint(painter: &Painter, rect: Rect, annotation: &Annotation) {
    match annotation {
        Annotation::Freehand {
            points,
            color,
            width,
            highlight,
        } => {
            let width = (width * rect.width()).max(1.0);
            let stroke = Stroke::new(width, *color);
            if points.len() == 1 {
                painter.circle_filled(screen(rect, points[0]), width / 2.0, *color);
                return;
            }
            for pair in points.windows(2) {
                let a = screen(rect, pair[0]);
                let b = screen(rect, pair[1]);
                if *highlight {
                    painter.line_segment([a, b], Stroke::new(width, *color));
                } else {
                    painter.line_segment([a, b], stroke);
                    painter.circle_filled(a, width / 2.0, *color);
                    painter.circle_filled(b, width / 2.0, *color);
                }
            }
        }
        Annotation::Shape {
            kind,
            start,
            end,
            color,
            width,
        } => {
            let a = screen(rect, *start);
            let b = screen(rect, *end);
            let width = (width * rect.width()).max(1.0);
            let stroke = Stroke::new(width, *color);
            match kind {
                ShapeKind::Rect => {
                    painter.rect_stroke(
                        Rect::from_two_pos(a, b),
                        CornerRadius::ZERO,
                        stroke,
                        StrokeKind::Middle,
                    );
                }
                ShapeKind::Ellipse => {
                    let points = annotate::ellipse(a.into(), b.into(), 48)
                        .map(Pos2::from)
                        .collect();
                    painter.add(Shape::line(points, stroke));
                }
                ShapeKind::Arrow => {
                    painter.line_segment([a, b], stroke);
                    let head = annotate::arrow_head(a.into(), b.into(), 10.0 + width * 2.0);
                    for tip in head {
                        painter.line_segment([b, tip.into()], stroke);
                    }
                }
            }
        }
        Annotation::Text {
            pos,
            text,
            color,
            size,
        } => {
            let font = FontId::new((size * rect.width()).max(12.0), FontFamily::Proportional);
            let galley = painter.layout_no_wrap(text.clone(), font, *color);
            painter.galley(screen(rect, *pos), galley, *color);
        }
    }
}

pub fn rasterize(image: &mut RgbaImage, annotations: &[Annotation]) {
    annotate::rasterize(image, annotations, |color| color.to_array(), text_mask);
}

/// Render text into a grayscale coverage mask with a system CJK font (pure Rust rasterizer).
fn text_mask(text: &str, pixel_height: i32) -> Option<image::GrayImage> {
    use ab_glyph::{Font, PxScale, ScaleFont, point};

    static FONT: LazyLock<Option<ab_glyph::FontVec>> = LazyLock::new(load_text_font);
    let font = FONT.as_ref()?;
    let scale = PxScale::from(pixel_height.max(1) as f32);
    let scaled = font.as_scaled(scale);
    let ascent = scaled.ascent();
    let descent = scaled.descent();
    let height = ((ascent - descent).ceil().max(1.0) as i32) + 4;
    let mut pen = 0.0f32;
    let mut glyphs = Vec::new();
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        let advance = scaled.h_advance(id);
        glyphs.push(id.with_scale_and_position(scale, point(pen, ascent + 2.0)));
        pen += advance;
    }
    let width = ((pen.ceil().max(1.0) as i32) + 4).max(1);
    let mut mask = vec![0u8; (width * height) as usize];
    for glyph in glyphs {
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let ox = bounds.min.x.round() as i32;
            let oy = bounds.min.y.round() as i32;
            outlined.draw(|x, y, coverage| {
                let px = ox + x as i32;
                let py = oy + y as i32;
                if px < 0 || py < 0 || px >= width || py >= height {
                    return;
                }
                let value = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
                let slot = &mut mask[(py * width + px) as usize];
                *slot = (*slot).max(value);
            });
        }
    }
    image::GrayImage::from_raw(width as u32, height as u32, mask)
}

fn load_text_font() -> Option<ab_glyph::FontVec> {
    const CANDIDATES: &[(&str, u32)] = &[
        ("/System/Library/Fonts/PingFang.ttc", 0),
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
        ("/Library/Fonts/Arial Unicode.ttf", 0),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0),
        ("C:\\Windows\\Fonts\\msyh.ttf", 0),
        ("C:\\Windows\\Fonts\\simhei.ttf", 0),
    ];
    CANDIDATES.iter().find_map(|&(path, index)| {
        let bytes = std::fs::read(path).ok()?;
        ab_glyph::FontVec::try_from_vec_and_index(bytes, index).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_annotation_rasterizes_red_pixels() {
        let mut image = RgbaImage::from_pixel(180, 80, image::Rgba([255, 255, 255, 255]));
        let annotation = Annotation::text(
            Pos2::new(0.05, 0.1),
            "测试A",
            Color32::from_rgb(230, 20, 20),
            0.1,
        );
        rasterize(&mut image, &[annotation]);
        let painted = image
            .pixels()
            .filter(|p| p[0] > 210 && p[1] < 180 && p[2] < 180)
            .count();
        assert!(painted > 20, "text mask produced {painted} painted pixels");
    }
}
