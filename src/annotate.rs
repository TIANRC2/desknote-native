//! Image annotation geometry shared by the viewer overlay and PNG export.

use std::f32::consts::TAU;
use std::io::Cursor;

use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, vec2};
use image::RgbaImage;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Highlighter,
    Rect,
    Ellipse,
    Arrow,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Arrow,
}

/// Coordinates are normalized to the image (0..1); width is a fraction of image width.
#[derive(Clone)]
pub enum Annotation {
    Freehand {
        points: Vec<Pos2>,
        color: Color32,
        width: f32,
        highlight: bool,
    },
    Shape {
        kind: ShapeKind,
        start: Pos2,
        end: Pos2,
        color: Color32,
        width: f32,
    },
}

impl Annotation {
    pub fn freehand(tool: Tool, color: Color32, start: Pos2) -> Self {
        let highlight = tool == Tool::Highlighter;
        Self::Freehand {
            points: vec![start],
            color,
            width: if highlight { 0.022 } else { 0.004 },
            highlight,
        }
    }

    pub fn shape(kind: ShapeKind, color: Color32, start: Pos2) -> Self {
        Self::Shape {
            kind,
            start,
            end: start,
            color,
            width: 0.004,
        }
    }
}

fn screen(rect: Rect, point: Pos2) -> Pos2 {
    rect.min + vec2(point.x * rect.width(), point.y * rect.height())
}

fn arrow_head(a: Pos2, b: Pos2, width: f32) -> (Pos2, Pos2) {
    let angle = (b.y - a.y).atan2(b.x - a.x);
    let length = 10.0 + width * 2.0;
    (
        Pos2::new(
            b.x - length * (angle - 0.5).cos(),
            b.y - length * (angle - 0.5).sin(),
        ),
        Pos2::new(
            b.x - length * (angle + 0.5).cos(),
            b.y - length * (angle + 0.5).sin(),
        ),
    )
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
                    let center = a + (b - a) / 2.0;
                    let radius = vec2((b.x - a.x).abs() / 2.0, (b.y - a.y).abs() / 2.0);
                    let points: Vec<Pos2> = (0..=48)
                        .map(|i| {
                            let t = i as f32 / 48.0 * TAU;
                            Pos2::new(
                                center.x + radius.x * t.cos(),
                                center.y + radius.y * t.sin(),
                            )
                        })
                        .collect();
                    painter.add(Shape::line(points, stroke));
                }
                ShapeKind::Arrow => {
                    painter.line_segment([a, b], stroke);
                    let (p1, p2) = arrow_head(a, b, width);
                    painter.line_segment([b, p1], stroke);
                    painter.line_segment([b, p2], stroke);
                }
            }
        }
    }
}

pub fn rasterize(image: &mut RgbaImage, annotations: &[Annotation]) {
    let width = image.width() as f32;
    let height = image.height() as f32;
    let pixel = |point: Pos2| Pos2::new(point.x * width, point.y * height);
    for annotation in annotations {
        match annotation {
            Annotation::Freehand {
                points,
                color,
                width: thickness,
                ..
            } => {
                let thickness = (thickness * width).max(1.0);
                if points.len() == 1 {
                    dot(image, pixel(points[0]), thickness, *color);
                }
                for pair in points.windows(2) {
                    line(image, pixel(pair[0]), pixel(pair[1]), thickness, *color);
                }
            }
            Annotation::Shape {
                kind,
                start,
                end,
                color,
                width: thickness,
            } => {
                let a = pixel(*start);
                let b = pixel(*end);
                let thickness = (thickness * width).max(1.0);
                match kind {
                    ShapeKind::Rect => {
                        let top_left = Pos2::new(a.x.min(b.x), a.y.min(b.y));
                        let bottom_right = Pos2::new(a.x.max(b.x), a.y.max(b.y));
                        let top_right = Pos2::new(bottom_right.x, top_left.y);
                        let bottom_left = Pos2::new(top_left.x, bottom_right.y);
                        line(image, top_left, top_right, thickness, *color);
                        line(image, top_right, bottom_right, thickness, *color);
                        line(image, bottom_right, bottom_left, thickness, *color);
                        line(image, bottom_left, top_left, thickness, *color);
                    }
                    ShapeKind::Ellipse => {
                        let center = a + (b - a) / 2.0;
                        let rx = (b.x - a.x).abs() / 2.0;
                        let ry = (b.y - a.y).abs() / 2.0;
                        let mut previous = None;
                        for i in 0..=96 {
                            let t = i as f32 / 96.0 * TAU;
                            let point = Pos2::new(center.x + rx * t.cos(), center.y + ry * t.sin());
                            if let Some(prev) = previous {
                                line(image, prev, point, thickness, *color);
                            }
                            previous = Some(point);
                        }
                    }
                    ShapeKind::Arrow => {
                        line(image, a, b, thickness, *color);
                        let (p1, p2) = arrow_head(a, b, thickness);
                        line(image, b, p1, thickness, *color);
                        line(image, b, p2, thickness, *color);
                    }
                }
            }
        }
    }
}

fn line(image: &mut RgbaImage, a: Pos2, b: Pos2, thickness: f32, color: Color32) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length = (dx * dx + dy * dy).sqrt();
    let steps = (length / (thickness * 0.35).max(1.0)).ceil().max(1.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        dot(
            image,
            Pos2::new(a.x + dx * t, a.y + dy * t),
            thickness,
            color,
        );
    }
}

fn dot(image: &mut RgbaImage, center: Pos2, thickness: f32, color: Color32) {
    let radius = thickness / 2.0;
    let min_x = (center.x - radius).floor().max(0.0) as u32;
    let max_x = (center.x + radius).ceil().min(image.width() as f32 - 1.0) as u32;
    let min_y = (center.y - radius).floor().max(0.0) as u32;
    let max_y = (center.y + radius).ceil().min(image.height() as f32 - 1.0) as u32;
    if min_x > max_x || min_y > max_y {
        return;
    }
    let src_alpha = color.a() as f32 / 255.0;
    let radius_sq = radius * radius;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            if (px - center.x).powi(2) + (py - center.y).powi(2) > radius_sq {
                continue;
            }
            let dst = image.get_pixel_mut(x, y);
            let alpha = src_alpha;
            let inv = 1.0 - alpha;
            dst[0] = (color.r() as f32 * alpha + dst[0] as f32 * inv).round() as u8;
            dst[1] = (color.g() as f32 * alpha + dst[1] as f32 * inv).round() as u8;
            dst[2] = (color.b() as f32 * alpha + dst[2] as f32 * inv).round() as u8;
            dst[3] = (255.0 * alpha + dst[3] as f32 * inv).round() as u8;
        }
    }
}

pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterize_changes_pixels_and_encodes_png() {
        let mut image = RgbaImage::from_pixel(40, 40, image::Rgba([255, 255, 255, 255]));
        let annotation = Annotation::Freehand {
            points: vec![Pos2::new(0.1, 0.5), Pos2::new(0.9, 0.5)],
            color: Color32::from_rgb(255, 0, 0),
            width: 0.08,
            highlight: false,
        };
        rasterize(&mut image, &[annotation]);
        let pixel = image.get_pixel(20, 20);
        assert!(pixel[0] > 200 && pixel[1] < 100);
        let png = encode_png(&image).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
    }
}
