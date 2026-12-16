//! Single-instance forwarding over a loopback TCP socket.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::thread;

const PORT: u16 = 37761;

pub enum StartResult {
    Primary,
    Secondary,
}

static QUEUE: LazyLock<Mutex<Vec<Vec<String>>>> = LazyLock::new(Default::default);
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();

pub fn start() -> StartResult {
    if let Ok(listener) = TcpListener::bind(("127.0.0.1", PORT)) {
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buffer = String::new();
                if stream.read_to_string(&mut buffer).is_err() {
                    continue;
                }
                if let Ok(args) = serde_json::from_str::<Vec<String>>(&buffer) {
                    QUEUE.lock().unwrap().push(args);
                    if let Some(ctx) = CTX.get() {
                        ctx.request_repaint();
                    }
                }
            }
        });
        return StartResult::Primary;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", PORT)) {
        if let Ok(payload) = serde_json::to_string(&args) {
            let _ = stream.write_all(payload.as_bytes());
            let _ = stream.flush();
        }
    }
    StartResult::Secondary
}

pub fn set_context(ctx: eframe::egui::Context) {
    let _ = CTX.set(ctx);
}

pub fn take_messages() -> Vec<Vec<String>> {
    std::mem::take(&mut *QUEUE.lock().unwrap())
}
