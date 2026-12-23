//! Confirm prompt rendered in its own viewport so a collapsed note's small window doesn't clip it.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use eframe::egui::{self, pos2, Id, Rect, Ui, ViewportBuilder, ViewportId};

use crate::ui::{self, PillStyle};

const WIDTH: f32 = 420.0;
const HEIGHT: f32 = 176.0;

struct Prompt {
    title: String,
    body: String,
    buttons: Vec<(String, PillStyle, bool)>,
    position: (f32, f32),
}

static PROMPTS: LazyLock<Mutex<HashMap<u64, Prompt>>> = LazyLock::new(Default::default);
static RESULTS: LazyLock<Mutex<HashMap<u64, usize>>> = LazyLock::new(Default::default);

fn viewport_id(instance_id: u64) -> ViewportId {
    ViewportId::from_hash_of(("close-prompt", instance_id))
}

pub fn show(
    instance_id: u64,
    title: &str,
    body: &str,
    buttons: &[(&str, PillStyle, bool)],
    anchor: Rect,
) {
    let position = (
        anchor.center().x - WIDTH / 2.0,
        anchor.center().y - HEIGHT / 2.0,
    );
    let mut prompts = PROMPTS.lock().unwrap();
    let prompt = prompts.entry(instance_id).or_insert_with(|| Prompt {
        title: String::new(),
        body: String::new(),
        buttons: Vec::new(),
        position,
    });
    prompt.title = title.to_string();
    prompt.body = body.to_string();
    prompt.buttons = buttons
        .iter()
        .map(|(label, style, enabled)| (label.to_string(), *style, *enabled))
        .collect();
    prompt.position = position;
}

pub fn clear(instance_id: u64) {
    PROMPTS.lock().unwrap().remove(&instance_id);
    RESULTS.lock().unwrap().remove(&instance_id);
}

pub fn take_result(instance_id: u64) -> Option<usize> {
    RESULTS.lock().unwrap().remove(&instance_id)
}

fn builder(position: (f32, f32)) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title("")
        .with_inner_size([WIDTH, HEIGHT])
        .with_position(pos2(position.0, position.1))
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_has_shadow(true)
        .with_visible(true)
}

pub fn deferred(ctx: &egui::Context) {
    let prompts: Vec<(u64, (f32, f32))> = PROMPTS
        .lock()
        .unwrap()
        .iter()
        .map(|(id, prompt)| (*id, prompt.position))
        .collect();
    for (instance_id, position) in prompts {
        ctx.show_viewport_deferred(viewport_id(instance_id), builder(position), move |ui, _| {
            deferred_ui(ui, instance_id);
        });
    }
}

fn deferred_ui(ui: &mut Ui, instance_id: u64) {
    let Some((title, body, buttons)) = PROMPTS.lock().unwrap().get(&instance_id).map(|prompt| {
        (prompt.title.clone(), prompt.body.clone(), prompt.buttons.clone())
    }) else {
        return;
    };
    let buttons: Vec<(&str, PillStyle, bool)> = buttons
        .iter()
        .map(|(label, style, enabled)| (label.as_str(), *style, *enabled))
        .collect();
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(ui::surface()))
        .show(ui, |ui| {
            if let Some(index) = ui::confirm_card(
                ui,
                Id::unique(("close-prompt-card", instance_id)),
                &title,
                &body,
                &buttons,
            ) {
                RESULTS.lock().unwrap().insert(instance_id, index);
                // 结果由主视口轮询处理，只重绘本视口不够
                ui.ctx().request_repaint_of(ViewportId::ROOT);
                ui.ctx().request_repaint();
            }
        });
}
