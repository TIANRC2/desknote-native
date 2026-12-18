//! Shared look and widgets matching the WebView2 (glisse) UI: glass pills,
//! circular icon buttons, popup menus and modal cards.

use eframe::egui::{
    self, Align2, Area, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Id, Order,
    Painter, Pos2, Rect, Response, Sense, Shadow, Shape, Stroke, StrokeKind, TextEdit, Ui,
    pos2, vec2,
};

pub const INK: Color32 = Color32::from_rgb(0x20, 0x21, 0x24);
pub const INK2: Color32 = Color32::from_rgb(0x58, 0x59, 0x5f);
pub const INK3: Color32 = Color32::from_rgb(0x7a, 0x7b, 0x83);
pub const ACCENT: Color32 = Color32::from_rgb(0x0b, 0x63, 0xf6);
pub const FILL_BLUE: Color32 = Color32::from_rgb(0x00, 0x88, 0xff);
pub const HAIR: Color32 = Color32::from_rgb(0xe8, 0xe8, 0xeb);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x38, 0x3c);
pub const DANGER_DARK: Color32 = Color32::from_rgb(0xc4, 0x32, 0x2b);
pub const SURFACE: Color32 = Color32::WHITE;

pub fn alpha(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

pub fn radius(px: f32) -> CornerRadius {
    CornerRadius::same(px.round().clamp(0.0, 255.0) as u8)
}

pub fn shadow(
    painter: &Painter,
    rect: Rect,
    corner: f32,
    offset: [i8; 2],
    blur: u8,
    spread: u8,
    color: Color32,
) {
    painter.add(
        Shadow {
            offset,
            blur,
            spread,
            color,
        }
        .as_shape(rect, radius(corner)),
    );
}

/// Soft card shadow used by glass pills and menus.
pub fn card_shadow(painter: &Painter, rect: Rect, corner: f32) {
    shadow(painter, rect, corner, [0, 2], 8, 0, Color32::from_black_alpha(16));
}

pub fn big_shadow(painter: &Painter, rect: Rect, corner: f32) {
    shadow(painter, rect, corner, [0, 12], 32, 0, Color32::from_black_alpha(40));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    NewWindow,
    Folder,
    Save,
    Grid,
    Search,
    More,
    Trash,
    Close,
    Gear,
    Pencil,
    Check,
    Rect,
    Ellipse,
    Arrow,
    File,
    Clock,
    Refresh,
    Note,
    Download,
}

fn line(painter: &Painter, a: Pos2, b: Pos2, color: Color32, width: f32) {
    painter.line_segment([a, b], Stroke::new(width, color));
}

fn polyline(painter: &Painter, points: &[(f32, f32)], map: &impl Fn(f32, f32) -> Pos2, color: Color32, width: f32) {
    for pair in points.windows(2) {
        line(painter, map(pair[0].0, pair[0].1), map(pair[1].0, pair[1].1), color, width);
    }
}

/// Draw a line icon centred on `center`; `size` is the square box in points.
pub fn paint_icon(painter: &Painter, center: Pos2, size: f32, icon: Icon, color: Color32, width: f32) {
    // Thin 1px strokes alias badly on 1x displays; keep every icon line legible.
    let width = width.max(1.7);
    let s = size / 16.0;
    let m = |x: f32, y: f32| pos2(center.x + (x - 8.0) * s, center.y + (y - 8.0) * s);
    match icon {
        Icon::NewWindow => {
            polyline(
                painter,
                &[
                    (12.8, 8.6),
                    (12.8, 12.2),
                    (3.8, 12.2),
                    (3.8, 3.8),
                    (7.4, 3.8),
                ],
                &m,
                color,
                width,
            );
            line(painter, m(11.6, 2.2), m(11.6, 6.4), color, width);
            line(painter, m(9.5, 4.3), m(13.7, 4.3), color, width);
        }
        Icon::Folder => {
            polyline(
                painter,
                &[(1.8, 4.5), (1.8, 3.3), (5.5, 3.3), (7.0, 4.9), (12.2, 4.9), (12.2, 6.0)],
                &m,
                color,
                width,
            );
            polyline(
                painter,
                &[(1.8, 6.0), (14.2, 6.0), (12.9, 12.2), (12.1, 12.9), (3.1, 12.9), (2.1, 12.2), (1.8, 6.0)],
                &m,
                color,
                width,
            );
        }
        Icon::Save => {
            painter.rect_stroke(
                Rect::from_min_max(m(2.8, 2.8), m(13.2, 13.2)),
                radius(1.0),
                Stroke::new(width, color),
                StrokeKind::Middle,
            );
            painter.rect_stroke(
                Rect::from_min_max(m(5.0, 2.8), m(9.6, 5.8)),
                radius(0.0),
                Stroke::new(width, color),
                StrokeKind::Middle,
            );
            painter.rect_stroke(
                Rect::from_min_max(m(4.9, 9.3), m(11.1, 13.2)),
                radius(0.0),
                Stroke::new(width, color),
                StrokeKind::Middle,
            );
        }
        Icon::Grid => {
            for (x, y) in [(2.2, 2.2), (9.0, 2.2), (2.2, 9.0), (9.0, 9.0)] {
                painter.rect_stroke(
                    Rect::from_min_max(m(x, y), m(x + 4.8, y + 4.8)),
                    radius(1.1 * s),
                    Stroke::new(width, color),
                    StrokeKind::Middle,
                );
            }
        }
        Icon::Search => {
            painter.circle_stroke(m(7.0, 7.25), 4.6 * s, Stroke::new(width, color));
            line(painter, m(10.4, 10.65), m(13.5, 13.75), color, width);
        }
        Icon::More => {
            for x in [3.6, 8.0, 12.4] {
                painter.circle_filled(m(x, 8.0), 1.35 * s, color);
            }
        }
        Icon::Trash => {
            line(painter, m(3.0, 4.5), m(13.0, 4.5), color, width);
            polyline(
                painter,
                &[(6.5, 4.5), (6.5, 3.2), (9.5, 3.2), (9.5, 4.5)],
                &m,
                color,
                width,
            );
            polyline(
                painter,
                &[
                    (4.3, 4.5),
                    (4.8, 12.8),
                    (5.8, 13.7),
                    (10.2, 13.7),
                    (11.2, 12.8),
                    (11.7, 4.5),
                ],
                &m,
                color,
                width,
            );
        }
        Icon::Close => {
            line(painter, m(4.0, 4.0), m(12.0, 12.0), color, width);
            line(painter, m(12.0, 4.0), m(4.0, 12.0), color, width);
        }
        Icon::Gear => {
            painter.circle_stroke(m(8.0, 8.0), 2.2 * s, Stroke::new(width, color));
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::TAU / 8.0;
                let dir = vec2(angle.cos(), angle.sin());
                line(
                    painter,
                    center + dir * 4.3 * s,
                    center + dir * 5.9 * s,
                    color,
                    width,
                );
            }
        }
        Icon::Pencil => {
            polyline(
                painter,
                &[
                    (10.8, 2.6),
                    (13.4, 5.2),
                    (5.4, 13.2),
                    (2.4, 13.6),
                    (2.8, 10.6),
                    (10.8, 2.6),
                ],
                &m,
                color,
                width,
            );
        }
        Icon::Check => {
            polyline(
                painter,
                &[(3.4, 8.4), (6.4, 11.4), (12.6, 4.8)],
                &m,
                color,
                width,
            );
        }
        Icon::Rect => {
            painter.rect_stroke(
                Rect::from_min_max(m(3.2, 4.7), m(14.8, 13.3)),
                radius(1.2 * s),
                Stroke::new(width, color),
                StrokeKind::Middle,
            );
        }
        Icon::Ellipse => {
            let mut points = Vec::new();
            for i in 0..=40 {
                let t = i as f32 / 40.0 * std::f32::consts::TAU;
                points.push(m(9.0 + 6.0 * t.cos(), 9.0 + 4.4 * t.sin()));
            }
            painter.add(Shape::line(points, Stroke::new(width, color)));
        }
        Icon::Arrow => {
            line(painter, m(4.0, 14.0), m(14.0, 4.0), color, width);
            polyline(painter, &[(14.0, 4.0), (9.2, 4.0)], &m, color, width);
            polyline(painter, &[(14.0, 4.0), (14.0, 8.8)], &m, color, width);
        }
        Icon::Clock => {
            painter.circle_stroke(m(8.0, 8.0), 5.9 * s, Stroke::new(width, color));
            line(painter, m(8.0, 4.6), m(8.0, 8.0), color, width);
            line(painter, m(8.0, 8.0), m(10.4, 9.5), color, width);
        }
        Icon::File => {
            polyline(
                painter,
                &[
                    (9.5, 1.8),
                    (4.2, 1.8),
                    (3.2, 2.8),
                    (3.2, 13.2),
                    (4.2, 14.2),
                    (11.8, 14.2),
                    (12.8, 13.2),
                    (12.8, 5.1),
                    (9.5, 1.8),
                ],
                &m,
                color,
                width,
            );
            polyline(painter, &[(9.5, 1.8), (9.5, 5.1), (12.8, 5.1)], &m, color, width);
        }
        Icon::Refresh => {
            let mut points = Vec::new();
            let start = -0.6_f32;
            let end = 4.4_f32;
            for i in 0..=28 {
                let t = start + (end - start) * i as f32 / 28.0;
                points.push(m(8.0 + 5.1 * t.cos(), 8.0 + 5.1 * t.sin()));
            }
            painter.add(Shape::line(points, Stroke::new(width, color)));
            polyline(painter, &[(13.3, 2.5), (13.3, 5.8), (10.0, 5.8)], &m, color, width);
        }
        Icon::Download => {
            line(painter, m(8.0, 2.5), m(8.0, 9.5), color, width);
            polyline(painter, &[(5.0, 6.5), (8.0, 9.5), (11.0, 6.5)], &m, color, width);
            line(painter, m(3.0, 12.5), m(13.0, 12.5), color, width);
        }
        Icon::Note => {
            let s24 = size / 24.0;
            let n = |x: f32, y: f32| pos2(center.x + (x - 12.0) * s24, center.y + (y - 12.0) * s24);
            polyline(
                painter,
                &[
                    (8.0, 4.5),
                    (6.5, 6.0),
                    (6.5, 18.0),
                    (8.0, 19.5),
                    (16.0, 19.5),
                    (17.5, 18.0),
                    (17.5, 6.0),
                    (16.0, 4.5),
                    (8.0, 4.5),
                ],
                &n,
                color,
                width,
            );
            polyline(painter, &[(8.0, 4.5), (16.0, 4.5)], &n, color, width);
            line(painter, n(9.0, 10.5), n(15.0, 10.5), color, width);
            line(painter, n(9.0, 14.0), n(13.0, 14.0), color, width);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CircleStyle {
    Glass,
    Red,
    Blue,
    Yellow,
}

/// Circular icon button (36px in the top bar, 28px in the clipboard panel).
pub fn circle_button(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    icon: Icon,
    style: CircleStyle,
    enabled: bool,
) -> Response {
    let response = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && response.hovered();
    let painter = ui.painter().clone();
    let corner = rect.width() / 2.0;
    let (fill, stroke, tint) = match style {
        CircleStyle::Glass => {
            if !enabled {
                (Color32::from_rgb(246, 246, 248), alpha(INK, 20), alpha(INK, 60))
            } else if hovered {
                (Color32::from_rgb(247, 247, 249), alpha(INK, 26), INK)
            } else {
                (Color32::from_rgba_unmultiplied(252, 252, 252, 240), alpha(INK, 18), INK)
            }
        }
        CircleStyle::Red => {
            let base = Color32::from_rgb(0xff, 0x38, 0x3c);
            if !enabled {
                (alpha(base, 90), Color32::TRANSPARENT, Color32::WHITE)
            } else if hovered {
                (Color32::from_rgb(255, 86, 90), Color32::TRANSPARENT, Color32::WHITE)
            } else {
                (alpha(base, 235), Color32::TRANSPARENT, Color32::WHITE)
            }
        }
        CircleStyle::Blue => {
            if hovered {
                (Color32::from_rgb(46, 156, 255), Color32::TRANSPARENT, Color32::WHITE)
            } else {
                (FILL_BLUE, Color32::TRANSPARENT, Color32::WHITE)
            }
        }
        CircleStyle::Yellow => {
            if hovered {
                (Color32::from_rgb(255, 225, 77), Color32::TRANSPARENT, Color32::from_rgb(0x3a, 0x2b, 0x00))
            } else {
                (Color32::from_rgb(255, 214, 10), Color32::TRANSPARENT, Color32::from_rgb(0x3a, 0x2b, 0x00))
            }
        }
    };
    if enabled {
        card_shadow(&painter, rect, corner);
    }
    painter.rect_filled(rect, radius(corner), fill);
    if stroke != Color32::TRANSPARENT {
        painter.rect_stroke(rect, radius(corner), Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    let icon_size = rect.width() * 0.5;
    let w = if icon == Icon::Close { 2.1 } else { 1.8 };
    paint_icon(&painter, rect.center(), icon_size, icon, tint, w);
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response
}

/// Toolbar item inside a group pill (transparent, hover highlight).
pub fn toolbar_item(ui: &mut Ui, id: Id, rect: Rect, icon: Icon, enabled: bool) -> Response {
    let response = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter().clone();
    if enabled && response.hovered() {
        painter.rect_filled(rect, radius(14.0), alpha(INK, 12));
    }
    let color = if enabled { INK } else { alpha(INK, 80) };
    paint_icon(&painter, rect.center(), 18.0, icon, color, 1.8);
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PillStyle {
    Glass,
    Filled,
    Destructive,
    BlueTint,
    Yellow,
}

/// Pill-shaped text button (modal footer, overview actions, settings rows).
pub fn pill_button(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    label: &str,
    style: PillStyle,
    enabled: bool,
) -> Response {
    let response = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let painter = ui.painter().clone();
    let corner = rect.height() / 2.0;
    let (fill, stroke, text) = match style {
        PillStyle::Glass => {
            if !enabled {
                (Color32::from_rgb(246, 246, 248), alpha(INK, 16), alpha(INK, 80))
            } else if pressed {
                (Color32::from_rgb(236, 238, 241), alpha(INK, 24), INK)
            } else if hovered {
                (Color32::from_rgb(250, 250, 251), alpha(INK, 30), INK)
            } else {
                (Color32::from_rgba_unmultiplied(252, 252, 252, 245), alpha(INK, 22), INK)
            }
        }
        PillStyle::Filled => {
            if !enabled {
                (alpha(FILL_BLUE, 90), Color32::TRANSPARENT, Color32::WHITE)
            } else if pressed {
                (Color32::from_rgb(0, 116, 219), Color32::TRANSPARENT, Color32::WHITE)
            } else if hovered {
                (Color32::from_rgb(59, 161, 255), Color32::TRANSPARENT, Color32::WHITE)
            } else {
                (FILL_BLUE, Color32::TRANSPARENT, Color32::WHITE)
            }
        }
        PillStyle::Destructive => {
            if !enabled {
                (alpha(DANGER, 16), Color32::TRANSPARENT, alpha(DANGER_DARK, 90))
            } else if pressed {
                (alpha(DANGER, 52), Color32::TRANSPARENT, DANGER_DARK)
            } else if hovered {
                (alpha(DANGER, 44), Color32::TRANSPARENT, DANGER_DARK)
            } else {
                (alpha(DANGER, 30), Color32::TRANSPARENT, DANGER_DARK)
            }
        }
        PillStyle::BlueTint => {
            if hovered {
                (alpha(ACCENT, 40), alpha(ACCENT, 70), ACCENT)
            } else {
                (alpha(ACCENT, 26), alpha(ACCENT, 56), ACCENT)
            }
        }
        PillStyle::Yellow => {
            if pressed {
                (Color32::from_rgb(240, 196, 0), Color32::TRANSPARENT, Color32::from_rgb(0x3a, 0x2b, 0x00))
            } else if hovered {
                (Color32::from_rgb(255, 225, 77), Color32::TRANSPARENT, Color32::from_rgb(0x3a, 0x2b, 0x00))
            } else {
                (Color32::from_rgb(255, 214, 10), Color32::TRANSPARENT, Color32::from_rgb(0x3a, 0x2b, 0x00))
            }
        }
    };
    if enabled && style != PillStyle::Destructive && style != PillStyle::BlueTint {
        card_shadow(&painter, rect, corner);
    }
    painter.rect_filled(rect, radius(corner), fill);
    if stroke != Color32::TRANSPARENT {
        painter.rect_stroke(rect, radius(corner), Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(14.0),
        if enabled { text } else { text },
    );
    if enabled && hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response
}

/// White glass pill behind a group of toolbar items.
pub fn paint_group(painter: &Painter, rect: Rect) {
    card_shadow(painter, rect, rect.height() / 2.0);
    painter.rect_filled(
        rect,
        radius(rect.height() / 2.0),
        Color32::from_rgba_unmultiplied(252, 252, 252, 240),
    );
    painter.rect_stroke(
        rect,
        radius(rect.height() / 2.0),
        Stroke::new(1.0, alpha(INK, 18)),
        StrokeKind::Inside,
    );
}

/// Search / find input: white pill, magnifier at left, optional trailing text.
pub fn search_field(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    value: &mut String,
    placeholder: &str,
    trailing: &str,
    focus_pending: &mut bool,
) -> Response {
    let painter = ui.painter().clone();
    let corner = rect.height() / 2.0;
    card_shadow(&painter, rect, corner);
    painter.rect_filled(
        rect,
        radius(corner),
        Color32::from_rgba_unmultiplied(252, 252, 252, 242),
    );
    painter.rect_stroke(
        rect,
        radius(corner),
        Stroke::new(1.0, alpha(INK, 22)),
        StrokeKind::Inside,
    );
    paint_icon(
        &painter,
        pos2(rect.min.x + 21.0, rect.center().y),
        18.0,
        Icon::Search,
        alpha(INK, 170),
        1.8,
    );
    let trailing_width = if trailing.is_empty() { 4.0 } else { 42.0 };
    let inner = Rect::from_min_max(
        pos2(rect.min.x + 40.0, rect.min.y + 4.0),
        pos2(rect.max.x - trailing_width, rect.max.y - 4.0),
    );
    let response = ui.put(
        inner,
        TextEdit::singleline(value)
            .id(id)
            .frame(Frame::NONE)
            .margin(egui::Margin::symmetric(0, 4))
            .font(FontId::new(14.0, FontFamily::Proportional))
            .text_color(INK)
            .hint_text(egui::RichText::new(placeholder).color(INK3))
            .desired_width(inner.width()),
    );
    if *focus_pending {
        response.request_focus();
        *focus_pending = false;
    }
    if !trailing.is_empty() {
        painter.text(
            pos2(rect.max.x - 16.0, rect.center().y),
            Align2::RIGHT_CENTER,
            trailing,
            FontId::proportional(12.0),
            INK3,
        );
    }
    response
}

/// Small keycap box used by shortcut fields and clipboard hints.
pub fn keycap(painter: &Painter, rect: Rect, text: &str) {
    painter.rect_filled(rect, radius(5.0), Color32::from_rgba_unmultiplied(255, 255, 255, 210));
    painter.rect_stroke(
        rect,
        radius(5.0),
        Stroke::new(1.0, alpha(INK, 22)),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(11.5),
        INK,
    );
}

pub fn keycap_width(ui: &Ui, text: &str) -> f32 {
    let w = text_width(ui, text, FontId::proportional(11.5));
    (w + 9.0).max(20.0)
}

/// Draw a "Ctrl+Alt+C" combo as keycaps, right-aligned inside `rect`.
pub fn paint_keycaps(painter: &Painter, ui: &Ui, rect: Rect, combo: &str) {
    let parts: Vec<&str> = combo.split('+').collect();
    let widths: Vec<f32> = parts.iter().map(|p| keycap_width(ui, p)).collect();
    let total: f32 = widths.iter().sum::<f32>() + 3.0 * (parts.len().saturating_sub(1)) as f32;
    let mut x = rect.max.x - total;
    for (part, w) in parts.iter().zip(widths) {
        let cap = Rect::from_min_size(pos2(x, rect.center().y - 10.0), vec2(w, 20.0));
        keycap(painter, cap, part);
        x += w + 3.0;
    }
}

pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_string(), font, Color32::BLACK)
            .size()
            .x
    })
}


/// Toggle switch matching glisse's iOS-style switch (36x20).
pub fn switch(ui: &mut Ui, id: Id, rect: Rect, checked: &mut bool) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    if response.clicked() {
        *checked = !*checked;
    }
    let on = *checked;
    let painter = ui.painter().clone();
    let track = Rect::from_center_size(rect.center(), vec2(36.0, 20.0));
    painter.rect_filled(
        track,
        radius(10.0),
        if on { Color32::from_rgb(0x34, 0xc7, 0x59) } else { Color32::from_rgb(0xcf, 0xd1, 0xd6) },
    );
    let thumb_x = if on { track.max.x - 11.0 } else { track.min.x + 11.0 };
    let thumb = Rect::from_center_size(pos2(thumb_x, track.center().y), vec2(16.0, 16.0));
    shadow(&painter, thumb, 8.0, [0, 1], 3, 0, Color32::from_black_alpha(50));
    painter.circle_filled(thumb.center(), 8.0, Color32::WHITE);
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response
}

/// Two-option segmented control; returns Some(new_index) when clicked.
pub fn segmented(ui: &mut Ui, id: Id, rect: Rect, labels: &[&str], selected: usize) -> Option<usize> {
    let painter = ui.painter().clone();
    painter.rect_filled(rect, radius(9.0), Color32::from_rgba_unmultiplied(118, 118, 128, 30));
    painter.rect_stroke(
        rect,
        radius(9.0),
        Stroke::new(1.0, alpha(INK, 16)),
        StrokeKind::Inside,
    );
    let tab_w = rect.width() / labels.len() as f32;
    let mut chosen = None;
    for (index, label) in labels.iter().enumerate() {
        let tab = Rect::from_min_size(
            pos2(rect.min.x + tab_w * index as f32, rect.min.y),
            vec2(tab_w, rect.height()),
        );
        if index == selected {
            let thumb = tab.shrink(2.0);
            shadow(&painter, thumb, 7.0, [0, 1], 3, 0, Color32::from_black_alpha(24));
            painter.rect_filled(thumb, radius(7.0), Color32::WHITE);
            painter.rect_stroke(
                thumb,
                radius(7.0),
                Stroke::new(1.0, alpha(INK, 18)),
                StrokeKind::Inside,
            );
        }
        let response = ui.interact(tab, id.with(index), Sense::click());
        if response.clicked() && index != selected {
            chosen = Some(index);
        }
        painter.text(
            tab.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(13.0),
            if index == selected { INK } else { INK2 },
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    chosen
}

/// White card frame for modals.
pub fn modal_frame() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .corner_radius(radius(16.0))
        .stroke(Stroke::new(1.0, HAIR))
        .inner_margin(egui::Margin::ZERO)
        .shadow(Shadow {
            offset: [0, 16],
            blur: 48,
            spread: 0,
            color: Color32::from_black_alpha(60),
        })
}

pub const MODAL_SCRIM: Color32 = Color32::from_rgba_premultiplied(24, 24, 27, 56);

/// Simple confirm dialog matching the WebView modal: title bar, body text, footer buttons.
/// Returns Some(index) when one of the footer buttons is clicked, None otherwise.
pub fn confirm_modal(
    ctx: &egui::Context,
    id: Id,
    title: &str,
    body: &str,
    buttons: &[(&str, PillStyle)],
    dismissible: bool,
) -> Option<usize> {
    let buttons: Vec<(&str, PillStyle, bool)> = buttons
        .iter()
        .map(|(label, style)| (*label, *style, true))
        .collect();
    confirm_modal_enabled(ctx, id, title, body, &buttons, dismissible)
}

/// Same confirm dialog, with per-button enabled states.
pub fn confirm_modal_enabled(
    ctx: &egui::Context,
    id: Id,
    title: &str,
    body: &str,
    buttons: &[(&str, PillStyle, bool)],
    dismissible: bool,
) -> Option<usize> {
    let mut clicked: Option<usize> = None;
    let response = egui::Modal::new(id)
        .backdrop_color(MODAL_SCRIM)
        .frame(modal_frame())
        .show(ctx, |ui| {
            ui.set_width(420.0);
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.label(egui::RichText::new(title).size(16.0).strong().color(INK));
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.add(
                    egui::Label::new(egui::RichText::new(body).size(14.5).color(INK2)).wrap(),
                );
                ui.add_space(20.0);
            });
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(20.0);
                    for (index, (label, style, enabled)) in buttons.iter().enumerate().rev() {
                        let w = (text_width(ui, label, FontId::proportional(14.0)) + 30.0).max(68.0);
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(w, 34.0), Sense::hover());
                        let response = pill_button(
                            ui,
                            id.with(("btn", index)),
                            rect,
                            label,
                            *style,
                            *enabled,
                        );
                        if response.clicked() {
                            clicked = Some(index);
                        }
                    }
                });
            });
            ui.add_space(20.0);
        });
    if dismissible && response.should_close() {
        return Some(usize::MAX);
    }
    clicked
}

pub struct MenuEntry {
    pub label: String,
    pub hint: Option<String>,
    pub icon: Option<Icon>,
    pub destructive: bool,
    pub enabled: bool,
}

pub enum MenuRow {
    Item(MenuEntry),
    Separator,
}

pub enum MenuOutcome {
    Open,
    Chosen(usize),
    Dismissed,
}

/// Custom popup menu with white card, hover plate, optional shortcut hints.
pub fn popup_menu(ctx: &egui::Context, id: Id, pos: Pos2, rows: &[MenuRow], width: f32) -> MenuOutcome {
    let screen = ctx.content_rect();
    let padding = 6.0;
    let item_h = 38.0;
    let sep_h = 12.0;
    let mut height = padding * 2.0;
    for row in rows {
        height += match row {
            MenuRow::Item(_) => item_h,
            MenuRow::Separator => sep_h,
        };
    }
    let mut x = pos.x;
    let mut y = pos.y;
    if x + width > screen.max.x - 8.0 {
        x = screen.max.x - 8.0 - width;
    }
    if y + height > screen.max.y - 8.0 {
        y = screen.max.y - 8.0 - height;
    }
    x = x.max(screen.min.x + 8.0);
    y = y.max(screen.min.y + 8.0);
    let card = Rect::from_min_size(pos2(x, y), vec2(width, height));

    let mut outcome = MenuOutcome::Open;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        outcome = MenuOutcome::Dismissed;
    }

    // Full-screen backdrop catches outside clicks so they don't reach widgets below.
    Area::new(id.with("backdrop"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let response = ui.interact(
                screen,
                id.with("backdrop-rect"),
                Sense::click(),
            );
            if response.clicked() || response.secondary_clicked() {
                let pointer = response.interact_pointer_pos().unwrap_or(Pos2::ZERO);
                if !card.contains(pointer) {
                    outcome = MenuOutcome::Dismissed;
                }
            }
        });

    Area::new(id.with("card"))
        .order(Order::Foreground)
        .fixed_pos(card.min)
        .show(ctx, |ui| {
            ui.set_min_size(card.size());
            let painter = ui.painter().clone();
            big_shadow(&painter, card, 16.0);
            painter.rect_filled(card, radius(16.0), SURFACE);
            painter.rect_stroke(
                card,
                radius(16.0),
                Stroke::new(1.0, alpha(INK, 18)),
                StrokeKind::Inside,
            );
            let mut row_y = card.min.y + padding;
            for (index, row) in rows.iter().enumerate() {
                match row {
                    MenuRow::Separator => {
                        let line_y = row_y + sep_h / 2.0;
                        line(
                            &painter,
                            pos2(card.min.x + 10.0, line_y),
                            pos2(card.max.x - 10.0, line_y),
                            HAIR,
                            1.0,
                        );
                        row_y += sep_h;
                    }
                    MenuRow::Item(entry) => {
                        let rect = Rect::from_min_size(
                            pos2(card.min.x + padding, row_y),
                            vec2(width - padding * 2.0, item_h),
                        );
                        let response = ui.interact(
                            rect,
                            id.with(("row", index)),
                            if entry.enabled { Sense::click() } else { Sense::hover() },
                        );
                        if entry.enabled && response.hovered() {
                            painter.rect_filled(rect, radius(10.0), alpha(INK, 16));
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let color = if !entry.enabled {
                            alpha(INK, 100)
                        } else if entry.destructive {
                            DANGER
                        } else {
                            INK
                        };
                        let mut text_x = rect.min.x + 10.0;
                        if let Some(icon) = entry.icon {
                            paint_icon(
                                &painter,
                                pos2(rect.min.x + 21.0, rect.center().y),
                                18.0,
                                icon,
                                color,
                                1.8,
                            );
                            text_x = rect.min.x + 38.0;
                        }
                        painter.text(
                            pos2(text_x, rect.center().y),
                            Align2::LEFT_CENTER,
                            &entry.label,
                            FontId::proportional(14.0),
                            color,
                        );
                        if let Some(hint) = &entry.hint {
                            painter.text(
                                pos2(rect.max.x - 10.0, rect.center().y),
                                Align2::RIGHT_CENTER,
                                hint,
                                FontId::proportional(12.0),
                                INK3,
                            );
                        }
                        if entry.enabled && response.clicked() {
                            outcome = MenuOutcome::Chosen(index);
                        }
                        row_y += item_h;
                    }
                }
            }
        });
    outcome
}
