//! Image annotation geometry shared by the viewer overlay and PNG export.

use std::f32::consts::TAU;
use std::io::Cursor;
use std::mem::size_of;

use eframe::egui::{
    Color32, CornerRadius, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
    vec2,
};
use image::RgbaImage;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BI_RGB,
    BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DRAW_TEXT_FORMAT, DT_LEFT, DT_NOCLIP, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, FF_DONTCARE,
    FW_NORMAL, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, TRANSPARENT,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Highlighter,
    Eraser,
    Rect,
    Ellipse,
    Arrow,
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Arrow,
}

/// Coordinates are normalized to the image (0..1); width/size are fractions of image width.
#[derive(Clone, PartialEq)]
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
    Text {
        pos: Pos2,
        text: String,
        color: Color32,
        size: f32,
    },
}

impl Annotation {
    pub fn freehand(tool: Tool, color: Color32, start: Pos2, width: f32) -> Self {
        let highlight = tool == Tool::Highlighter;
        Self::Freehand {
            points: vec![start],
            color,
            width,
            highlight,
        }
    }

    pub fn shape(kind: ShapeKind, color: Color32, start: Pos2, width: f32) -> Self {
        Self::Shape {
            kind,
            start,
            end: start,
            color,
            width,
        }
    }

    pub fn text(pos: Pos2, text: impl Into<String>, color: Color32, size: f32) -> Self {
        Self::Text {
            pos,
            text: text.into(),
            color,
            size,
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
        Annotation::Text {
            pos,
            text,
            color,
            size,
        } => {
            let font = FontId::new(
                (size * rect.width()).max(12.0),
                FontFamily::Proportional,
            );
            let galley = painter.layout_no_wrap(text.clone(), font, *color);
            painter.galley(screen(rect, *pos), galley, *color);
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
            Annotation::Text {
                pos,
                text,
                color,
                size,
            } => {
                let pixel_height = (size * width).round().max(12.0) as i32;
                if let Some((mask_w, mask_h, mask)) = text_mask(text, pixel_height) {
                    let origin = pixel(*pos);
                    let ox = origin.x.round() as i32;
                    let oy = origin.y.round() as i32;
                    let src_alpha = color.a() as f32 / 255.0;
                    for y in 0..mask_h {
                        for x in 0..mask_w {
                            let coverage = mask[(y * mask_w + x) as usize];
                            if coverage == 0 {
                                continue;
                            }
                            let px = ox + x as i32;
                            let py = oy + y as i32;
                            if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                                continue;
                            }
                            let alpha = (coverage as f32 / 255.0) * src_alpha;
                            let dst = image.get_pixel_mut(px as u32, py as u32);
                            let inv = 1.0 - alpha;
                            dst[0] = (color.r() as f32 * alpha + dst[0] as f32 * inv).round() as u8;
                            dst[1] = (color.g() as f32 * alpha + dst[1] as f32 * inv).round() as u8;
                            dst[2] = (color.b() as f32 * alpha + dst[2] as f32 * inv).round() as u8;
                            dst[3] = (255.0 * alpha + dst[3] as f32 * inv).round() as u8;
                        }
                    }
                }
            }
        }
    }
}

/// Render text into a grayscale coverage mask with GDI (keeps CJK glyph support).
fn text_mask(text: &str, pixel_height: i32) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let hdc: HDC = CreateCompatibleDC(None);
        if hdc.0.is_null() {
            return None;
        }
        let font = CreateFontW(
            -pixel_height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            FF_DONTCARE.0 as u32,
            w!("Microsoft YaHei UI"),
        );
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
        let width = (size.cx.max(1) + 4) as i32;
        let height = (size.cy.max(pixel_height).max(1) + 4) as i32;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(
            Some(hdc),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        ) else {
            SelectObject(hdc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteDC(hdc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            SelectObject(hdc, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteDC(hdc);
            return None;
        }
        let old_bitmap = SelectObject(hdc, HGDIOBJ(bitmap.0));
        let count = (width as usize) * (height as usize);
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, count);
        pixels.fill(0x00FF_FFFF);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0));
        let mut area = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let flags = DRAW_TEXT_FORMAT(
            DT_SINGLELINE.0 | DT_LEFT.0 | DT_TOP.0 | DT_NOPREFIX.0 | DT_NOCLIP.0,
        );
        let drawn = DrawTextW(hdc, &mut wide, &mut area, flags);
        let _ = GdiFlush();
        let result = if drawn > 0 {
            let mut mask = Vec::with_capacity(count);
            for pixel in pixels.iter() {
                let b = pixel & 0xFF;
                let g = (pixel >> 8) & 0xFF;
                let r = (pixel >> 16) & 0xFF;
                let luminance = ((b + g + r) / 3).min(255) as u8;
                mask.push(255 - luminance);
            }
            Some((width as u32, height as u32, mask))
        } else {
            None
        };
        SelectObject(hdc, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        SelectObject(hdc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteDC(hdc);
        result
    }
}

fn scaled_point(point: Pos2, y_scale: f32) -> Pos2 {
    Pos2::new(point.x, point.y * y_scale)
}

fn point_segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= 1e-12 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn segments_intersect(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> bool {
    let cross = |u: Vec2, v: Vec2| u.x * v.y - u.y * v.x;
    let ab = b - a;
    let cd = d - c;
    let d1 = cross(ab, c - a);
    let d2 = cross(ab, d - a);
    let d3 = cross(cd, a - c);
    let d4 = cross(cd, b - c);
    (d1 * d2 <= 0.0) && (d3 * d4 <= 0.0)
}

fn segment_segment_distance(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> f32 {
    if segments_intersect(a, b, c, d) {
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

fn point_to_path_distance(p: Pos2, path: &[Pos2]) -> f32 {
    if path.is_empty() {
        return f32::INFINITY;
    }
    if path.len() == 1 {
        return p.distance(path[0]);
    }
    path.windows(2)
        .map(|pair| point_segment_distance(p, pair[0], pair[1]))
        .fold(f32::INFINITY, f32::min)
}

fn shape_segments(annotation: &Annotation, y_scale: f32) -> Vec<(Pos2, Pos2)> {
    let s = |p: Pos2| scaled_point(p, y_scale);
    match annotation {
        Annotation::Shape {
            kind,
            start,
            end,
            width,
            ..
        } => {
            let a = s(*start);
            let b = s(*end);
            match kind {
                ShapeKind::Rect => {
                    let top_left = Pos2::new(a.x.min(b.x), a.y.min(b.y));
                    let bottom_right = Pos2::new(a.x.max(b.x), a.y.max(b.y));
                    let top_right = Pos2::new(bottom_right.x, top_left.y);
                    let bottom_left = Pos2::new(top_left.x, bottom_right.y);
                    vec![
                        (top_left, top_right),
                        (top_right, bottom_right),
                        (bottom_right, bottom_left),
                        (bottom_left, top_left),
                    ]
                }
                ShapeKind::Ellipse => {
                    let center = a + (b - a) / 2.0;
                    let rx = (b.x - a.x).abs() / 2.0;
                    let ry = (b.y - a.y).abs() / 2.0;
                    let points: Vec<Pos2> = (0..=32)
                        .map(|i| {
                            let t = i as f32 / 32.0 * TAU;
                            Pos2::new(center.x + rx * t.cos(), center.y + ry * t.sin())
                        })
                        .collect();
                    points.windows(2).map(|pair| (pair[0], pair[1])).collect()
                }
                ShapeKind::Arrow => {
                    let angle = (b.y - a.y).atan2(b.x - a.x);
                    let length = 0.018 + width * 2.0;
                    let p1 = Pos2::new(
                        b.x - length * (angle - 0.5).cos(),
                        b.y - length * (angle - 0.5).sin(),
                    );
                    let p2 = Pos2::new(
                        b.x - length * (angle + 0.5).cos(),
                        b.y - length * (angle + 0.5).sin(),
                    );
                    vec![(a, b), (b, p1), (b, p2)]
                }
            }
        }
        _ => Vec::new(),
    }
}

fn text_bounds(annotation: &Annotation, y_scale: f32) -> Option<Rect> {
    let Annotation::Text { pos, text, size, .. } = annotation else {
        return None;
    };
    let size = *size;
    let units: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { 0.56 } else { 1.0 })
        .sum();
    let width = units * size;
    let height = size;
    let top_left = scaled_point(*pos, y_scale);
    Some(Rect::from_min_size(
        top_left,
        vec2(width.max(size * 0.6), height),
    ))
}

fn path_hits_segments(
    path: &[Pos2],
    segments: &[(Pos2, Pos2)],
    radius: f32,
    y_scale: f32,
) -> bool {
    let scaled_path: Vec<Pos2> = path.iter().map(|p| scaled_point(*p, y_scale)).collect();
    if scaled_path.is_empty() {
        return false;
    }
    if scaled_path.len() == 1 {
        return segments.iter().any(|(a, b)| {
            point_segment_distance(scaled_path[0], *a, *b) <= radius
        });
    }
    segments.iter().any(|(a, b)| {
        scaled_path.windows(2).any(|pair| {
            segment_segment_distance(*a, *b, pair[0], pair[1]) <= radius
        })
    })
}

/// Erase parts of annotations covered by the eraser path.
/// Freehand strokes are split; shapes and text are removed when touched.
pub fn erase_annotations(
    annotations: &[Annotation],
    path: &[Pos2],
    radius: f32,
    y_scale: f32,
) -> Vec<Annotation> {
    if path.is_empty() {
        return annotations.to_vec();
    }
    let scaled_path: Vec<Pos2> = path.iter().map(|p| scaled_point(*p, y_scale)).collect();
    let mut out = Vec::new();
    for annotation in annotations {
        match annotation {
            Annotation::Freehand {
                points,
                color,
                width,
                highlight,
            } => {
                let mut pieces: Vec<Vec<Pos2>> = Vec::new();
                let mut current: Vec<Pos2> = Vec::new();
                for point in points {
                    let sp = scaled_point(*point, y_scale);
                    let covered = point_to_path_distance(sp, &scaled_path) <= radius;
                    if covered {
                        if !current.is_empty() {
                            pieces.push(std::mem::take(&mut current));
                        }
                    } else {
                        current.push(*point);
                    }
                }
                if !current.is_empty() {
                    pieces.push(current);
                }
                for piece in pieces {
                    out.push(Annotation::Freehand {
                        points: piece,
                        color: *color,
                        width: *width,
                        highlight: *highlight,
                    });
                }
            }
            Annotation::Shape { width, .. } => {
                let segments = shape_segments(annotation, y_scale);
                if !path_hits_segments(path, &segments, radius + width * 0.5, y_scale) {
                    out.push(annotation.clone());
                }
            }
            Annotation::Text { .. } => {
                let Some(bounds) = text_bounds(annotation, y_scale) else {
                    out.push(annotation.clone());
                    continue;
                };
                let expanded = bounds.expand(radius);
                let touched = scaled_path.iter().any(|p| expanded.contains(*p))
                    || path_hits_segments(
                        path,
                        &[
                            (bounds.left_top(), bounds.right_top()),
                            (bounds.right_top(), bounds.right_bottom()),
                            (bounds.right_bottom(), bounds.left_bottom()),
                            (bounds.left_bottom(), bounds.left_top()),
                        ],
                        radius,
                        y_scale,
                    );
                if !touched {
                    out.push(annotation.clone());
                }
            }
        }
    }
    out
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

    #[test]
    fn eraser_splits_freehand_and_removes_shapes_and_text() {
        let stroke = Annotation::Freehand {
            points: vec![
                Pos2::new(0.1, 0.5),
                Pos2::new(0.3, 0.5),
                Pos2::new(0.5, 0.5),
                Pos2::new(0.7, 0.5),
                Pos2::new(0.9, 0.5),
            ],
            color: Color32::from_rgb(0, 0, 0),
            width: 0.01,
            highlight: false,
        };
        let rect = Annotation::shape(
            ShapeKind::Rect,
            Color32::from_rgb(0, 0, 0),
            Pos2::new(0.2, 0.2),
            0.004,
        );
        let rect = match rect {
            Annotation::Shape {
                kind,
                start: _,
                color,
                width,
                ..
            } => Annotation::Shape {
                kind,
                start: Pos2::new(0.2, 0.2),
                end: Pos2::new(0.4, 0.4),
                color,
                width,
            },
            other => other,
        };
        let text = Annotation::text(
            Pos2::new(0.6, 0.6),
            "笔记",
            Color32::from_rgb(0, 0, 200),
            0.08,
        );
        let annotations = vec![stroke, rect, text];
        let erased = erase_annotations(&annotations, &[Pos2::new(0.5, 0.5)], 0.05, 1.0);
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

        let erased = erase_annotations(&annotations, &[Pos2::new(0.25, 0.25)], 0.05, 1.0);
        assert!(!erased
            .iter()
            .any(|a| matches!(a, Annotation::Shape { .. })));
        assert!(erased.iter().any(|a| matches!(a, Annotation::Text { .. })));

        let erased = erase_annotations(&annotations, &[Pos2::new(0.65, 0.65)], 0.05, 1.0);
        assert!(!erased
            .iter()
            .any(|a| matches!(a, Annotation::Text { .. })));
    }
}
