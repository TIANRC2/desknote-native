//! Normalized annotation geometry, erasure and PNG export, independent of any UI.

use image::{GrayImage, RgbaImage};
use std::{f32::consts::TAU, io::Cursor};

pub type Point = [f32; 2];
pub type Color = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Highlighter,
    Eraser,
    Rect,
    Ellipse,
    Arrow,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Arrow,
}

/// Coordinates are normalized to the image (0..1), sizes relative to its width.
/// Editors may keep native point and color values without copying entire strokes.
#[derive(Clone, Debug, PartialEq)]
pub enum Annotation<P = Point, C = Color> {
    Freehand {
        points: Vec<P>,
        color: C,
        width: f32,
        highlight: bool,
    },
    Shape {
        kind: ShapeKind,
        start: P,
        end: P,
        color: C,
        width: f32,
    },
    Text {
        pos: P,
        text: String,
        color: C,
        size: f32,
    },
}

impl<P: Copy, C> Annotation<P, C> {
    pub fn freehand(tool: Tool, color: C, start: P, width: f32) -> Self {
        Self::Freehand {
            points: vec![start],
            color,
            width,
            highlight: tool == Tool::Highlighter,
        }
    }

    pub fn shape(kind: ShapeKind, color: C, start: P, width: f32) -> Self {
        Self::Shape {
            kind,
            start,
            end: start,
            color,
            width,
        }
    }

    pub fn text(pos: P, text: impl Into<String>, color: C, size: f32) -> Self {
        Self::Text {
            pos,
            text: text.into(),
            color,
            size,
        }
    }
}

pub fn arrow_head([ax, ay]: Point, [bx, by]: Point, length: f32) -> [Point; 2] {
    let angle = (by - ay).atan2(bx - ax);
    [angle - 0.5, angle + 0.5].map(|t| [bx - length * t.cos(), by - length * t.sin()])
}

pub fn ellipse([ax, ay]: Point, [bx, by]: Point, steps: u32) -> impl Iterator<Item = Point> {
    let (dx, dy) = ((bx - ax) / 2.0, (by - ay) / 2.0);
    let (cx, cy) = (ax + dx, ay + dy);
    let steps = steps.max(1);
    (0..=steps).map(move |i| {
        let t = i as f32 / steps as f32 * TAU;
        [cx + dx.abs() * t.cos(), cy + dy.abs() * t.sin()]
    })
}

type Segment = (Point, Point);

fn rectangle([ax, ay]: Point, [bx, by]: Point) -> [Segment; 4] {
    let (left, right) = (ax.min(bx), ax.max(bx));
    let (top, bottom) = (ay.min(by), ay.max(by));
    [
        ([left, top], [right, top]),
        ([right, top], [right, bottom]),
        ([right, bottom], [left, bottom]),
        ([left, bottom], [left, top]),
    ]
}

fn shape_segments(
    kind: ShapeKind,
    a: Point,
    b: Point,
    arrow_length: f32,
    steps: u32,
) -> Vec<Segment> {
    match kind {
        ShapeKind::Rect => rectangle(a, b).to_vec(),
        ShapeKind::Ellipse => {
            let mut points = ellipse(a, b, steps);
            let mut previous = points.next().unwrap();
            points
                .map(|p| (std::mem::replace(&mut previous, p), p))
                .collect()
        }
        ShapeKind::Arrow => {
            let [p, q] = arrow_head(a, b, arrow_length);
            vec![(a, b), (b, p), (b, q)]
        }
    }
}

fn distance([x, y]: Point, [u, v]: Point) -> f32 {
    (x - u).hypot(y - v)
}

fn point_segment_distance(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-12 {
        return distance(p, a);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    distance(p, [a[0] + dx * t, a[1] + dy * t])
}

fn segment_segment_distance(a: Point, b: Point, c: Point, d: Point) -> f32 {
    let cross = |a: Point, b: Point, p: Point| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    // Match the original eraser's inclusive cross-product test.
    if cross(a, b, c) * cross(a, b, d) <= 0.0 && cross(c, d, a) * cross(c, d, b) <= 0.0 {
        return 0.0;
    }
    [
        point_segment_distance(a, c, d),
        point_segment_distance(b, c, d),
        point_segment_distance(c, a, b),
        point_segment_distance(d, a, b),
    ]
    .into_iter()
    .fold(f32::INFINITY, f32::min)
}

fn path_hits_segments(path: &[Point], segments: &[Segment], radius: f32) -> bool {
    segments.iter().any(|&(a, b)| match path {
        [p] => point_segment_distance(*p, a, b) <= radius,
        _ => path
            .windows(2)
            .any(|pair| segment_segment_distance(a, b, pair[0], pair[1]) <= radius),
    })
}

/// Split strokes at covered samples. Remove touched shapes or text in one piece.
/// The image's height-to-width ratio puts both axes in the same distance units.
pub fn erase_annotations<P: Copy + Into<Point>, C: Copy>(
    annotations: &[Annotation<P, C>],
    path: &[P],
    radius: f32,
    y_scale: f32,
) -> Vec<Annotation<P, C>> {
    if path.is_empty() {
        return annotations.to_vec();
    }
    let scale = |&p: &P| {
        let [x, y] = p.into();
        [x, y * y_scale]
    };
    let path: Vec<_> = path.iter().map(scale).collect();
    let mut out = Vec::new();
    for annotation in annotations {
        let touched = match annotation {
            Annotation::Freehand {
                points,
                color,
                width,
                highlight,
            } => {
                let covered = |p: &P| {
                    let p = scale(p);
                    match path.as_slice() {
                        [q] => distance(p, *q) <= radius,
                        _ => path
                            .windows(2)
                            .any(|pair| point_segment_distance(p, pair[0], pair[1]) <= radius),
                    }
                };
                for piece in points.split(covered).filter(|piece| !piece.is_empty()) {
                    out.push(Annotation::Freehand {
                        points: piece.to_vec(),
                        color: *color,
                        width: *width,
                        highlight: *highlight,
                    });
                }
                continue;
            }
            Annotation::Shape {
                kind,
                start,
                end,
                width,
                ..
            } => {
                // Erasure works in normalized coordinates, unlike pixel rendering.
                let lines =
                    shape_segments(*kind, scale(start), scale(end), 0.018 + width * 2.0, 32);
                path_hits_segments(&path, &lines, radius + width * 0.5)
            }
            Annotation::Text {
                pos, text, size, ..
            } => {
                let units: f32 = text
                    .chars()
                    .map(|c| if c.is_ascii() { 0.56 } else { 1.0 })
                    .sum();
                let [x, y] = scale(pos);
                let right = x + (units * size).max(size * 0.6);
                let bottom = y + size;
                path.iter().any(|&[px, py]| {
                    px >= x - radius
                        && px <= right + radius
                        && py >= y - radius
                        && py <= bottom + radius
                }) || path_hits_segments(&path, &rectangle([x, y], [right, bottom]), radius)
            }
        };
        if !touched {
            out.push(annotation.clone());
        }
    }
    out
}

/// The platform supplies the existing RGBA bytes and its system font coverage.
/// Keep the v0.6.13 channel math, including the highlighter's premultiplied bytes.
pub fn rasterize<P: Copy + Into<Point>, C: Copy>(
    image: &mut RgbaImage,
    annotations: &[Annotation<P, C>],
    rgba: impl Fn(C) -> Color,
    text_mask: impl Fn(&str, i32) -> Option<GrayImage>,
) {
    let width = image.width() as f32;
    let height = image.height() as f32;
    if width == 0.0 || height == 0.0 {
        return;
    }
    let pixel = |p: P| {
        let [x, y] = p.into();
        [x * width, y * height]
    };
    for annotation in annotations {
        match annotation {
            Annotation::Freehand {
                points,
                color,
                width: w,
                ..
            } => {
                let thickness = (w * width).max(1.0);
                let color = rgba(*color);
                if let [p] = points.as_slice() {
                    dot(image, pixel(*p), thickness, color);
                }
                for pair in points.windows(2) {
                    line(image, pixel(pair[0]), pixel(pair[1]), thickness, color);
                }
            }
            Annotation::Shape {
                kind,
                start,
                end,
                color,
                width: w,
            } => {
                let thickness = (w * width).max(1.0);
                let color = rgba(*color);
                let lines = shape_segments(
                    *kind,
                    pixel(*start),
                    pixel(*end),
                    10.0 + thickness * 2.0,
                    96,
                );
                for (a, b) in lines {
                    line(image, a, b, thickness, color);
                }
            }
            Annotation::Text {
                pos,
                text,
                color,
                size,
            } => {
                let pixel_height = (size * width).round().max(12.0) as i32;
                if let Some(mask) = text_mask(text, pixel_height) {
                    let [ox, oy] = pixel(*pos).map(|v| v.round() as i32);
                    let color = rgba(*color);
                    for (x, y, coverage) in mask.enumerate_pixels() {
                        let (px, py) = (ox + x as i32, oy + y as i32);
                        if coverage[0] == 0
                            || px < 0
                            || py < 0
                            || px >= width as i32
                            || py >= height as i32
                        {
                            continue;
                        }
                        blend(
                            image.get_pixel_mut(px as u32, py as u32),
                            color,
                            coverage[0],
                        );
                    }
                }
            }
        }
    }
}

fn blend(dst: &mut image::Rgba<u8>, color: Color, coverage: u8) {
    let alpha = (coverage as f32 / 255.0) * (color[3] as f32 / 255.0);
    let inv = 1.0 - alpha;
    for i in 0..3 {
        dst[i] = (color[i] as f32 * alpha + dst[i] as f32 * inv).round() as u8;
    }
    dst[3] = (255.0 * alpha + dst[3] as f32 * inv).round() as u8;
}

fn line(image: &mut RgbaImage, a: Point, b: Point, thickness: f32, color: Color) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let length = (dx * dx + dy * dy).sqrt();
    let steps = (length / (thickness * 0.35).max(1.0)).ceil().max(1.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        dot(image, [a[0] + dx * t, a[1] + dy * t], thickness, color);
    }
}

fn dot(image: &mut RgbaImage, [cx, cy]: Point, thickness: f32, color: Color) {
    let radius = thickness / 2.0;
    let min_x = (cx - radius).floor().max(0.0) as u32;
    let max_x = (cx + radius).ceil().min(image.width() as f32 - 1.0) as u32;
    let min_y = (cy - radius).floor().max(0.0) as u32;
    let max_y = (cy + radius).ceil().min(image.height() as f32 - 1.0) as u32;
    let radius_sq = radius * radius;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            if (px - cx).powi(2) + (py - cy).powi(2) > radius_sq {
                continue;
            }
            blend(image.get_pixel_mut(x, y), color, 255);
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
            points: vec![[0.1, 0.5], [0.9, 0.5]],
            color: [255, 0, 0, 255],
            width: 0.08,
            highlight: false,
        };
        rasterize(&mut image, &[annotation], |c| c, |_, _| None);
        let pixel = image.get_pixel(20, 20);
        assert!(pixel[0] > 200 && pixel[1] < 100);
        let png = encode_png(&image).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn eraser_splits_freehand_and_removes_shapes_and_text() {
        let stroke = Annotation::Freehand {
            points: vec![[0.1, 0.5], [0.3, 0.5], [0.5, 0.5], [0.7, 0.5], [0.9, 0.5]],
            color: [0, 0, 0, 255],
            width: 0.01,
            highlight: false,
        };
        let rect = Annotation::Shape {
            kind: ShapeKind::Rect,
            start: [0.2, 0.2],
            end: [0.4, 0.4],
            color: [0, 0, 0, 255],
            width: 0.004,
        };
        let text = Annotation::text([0.6, 0.6], "笔记", [0, 0, 200, 255], 0.08);
        let annotations = vec![stroke, rect, text];
        let erased = erase_annotations(&annotations, &[[0.5, 0.5]], 0.05, 1.0);
        assert_eq!(erased.len(), 4);
        let pieces: Vec<_> = erased
            .iter()
            .filter_map(|a| match a {
                Annotation::Freehand { points, .. } => Some(points.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].len(), 2);
        assert_eq!(pieces[1].len(), 2);
        assert!(erased.iter().any(|a| matches!(a, Annotation::Shape { .. })));
        assert!(erased.iter().any(|a| matches!(a, Annotation::Text { .. })));

        let erased = erase_annotations(&annotations, &[[0.25, 0.25]], 0.05, 1.0);
        assert!(!erased.iter().any(|a| matches!(a, Annotation::Shape { .. })));
        assert!(erased.iter().any(|a| matches!(a, Annotation::Text { .. })));

        let erased = erase_annotations(&annotations, &[[0.65, 0.65]], 0.05, 1.0);
        assert!(!erased.iter().any(|a| matches!(a, Annotation::Text { .. })));
    }

    #[test]
    fn erasure_respects_aspect_ratio_and_intersecting_paths() {
        let stroke: Annotation =
            Annotation::freehand(Tool::Highlighter, [110, 92, 4, 110], [0.5, 0.5], 0.03);
        let strokes = [stroke];
        let path = [[0.5, 0.53]];
        assert_eq!(erase_annotations(&strokes, &path, 0.02, 2.0), strokes);
        assert!(erase_annotations(&strokes, &path, 0.02, 0.5).is_empty());
        for kind in [ShapeKind::Arrow, ShapeKind::Ellipse, ShapeKind::Rect] {
            let shape: Annotation = Annotation::Shape {
                kind,
                start: [0.9, 0.8],
                end: [0.1, 0.2],
                color: [255; 4],
                width: 0.004,
            };
            let path = [[0.5, 0.0], [0.5, 1.0]];
            assert!(erase_annotations(&[shape], &path, 0.01, 1.5).is_empty());
        }
    }

    #[test]
    fn text_mask_clips_and_blends_on_a_transparent_portrait() {
        let mut image = RgbaImage::new(10, 20);
        let text: Annotation = Annotation::text([0.9, 0.95], "字", [200, 20, 10, 255], 0.1);
        rasterize(
            &mut image,
            &[text],
            |c| c,
            |s, size| {
                assert_eq!((s, size), ("字", 12));
                Some(GrayImage::from_pixel(2, 2, image::Luma([128])))
            },
        );
        assert_eq!(image.get_pixel(9, 19).0, [100, 10, 5, 128]);
        assert_eq!(image.pixels().filter(|p| p[3] != 0).count(), 1);
    }
}
