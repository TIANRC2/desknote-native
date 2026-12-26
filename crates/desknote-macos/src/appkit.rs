//! Single-window AppKit experiment. No application profile, global hotkeys or updater.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use desknote_core::attachments::{import_media, prepare_import};
use desknote_core::document::Media;
use desknote_macos::editor::{Change, Editor, Ticket};
use desknote_macos::lab::Lab;
use objc2::rc::{Retained, Weak, autoreleasepool};
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSBackingStoreType, NSEventModifierFlags, NSMenu, NSMenuItem,
    NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypeString, NSTextDelegate, NSTextInputClient,
    NSTextStorage, NSTextStorageDelegate, NSTextStorageEditActions, NSTextView, NSTextViewDelegate,
    NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSData, NSDate, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect,
    NSRunLoop, NSSize, NSString, NSTimer, NSValue, ns_string,
};

type Completion = (Ticket, Result<Media, String>);

struct State {
    lab: RefCell<Lab>,
    editor: RefCell<Editor>,
    window: Retained<NSWindow>,
    text: Retained<NSTextView>,
    storage: Retained<NSTextStorage>,
    rendering: Cell<bool>,
    change: Cell<Option<Change>>,
    invalid: Cell<bool>,
    sender: Sender<Completion>,
    receiver: Receiver<Completion>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    own_clipboard: RefCell<Option<(isize, String)>>,
}

// AppKit owns marked text and the live selection. No RefMut of the model
// survives a call into AppKit. Delegate references are weak, run() owns us.
define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    #[name = "DeskNoteEditorDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationShouldTerminate:))]
        fn terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            if self.allow_close(&self.ivars().window) {
                self.stop_timer();
                NSApplicationTerminateReply::TerminateNow
            } else {
                NSApplicationTerminateReply::TerminateCancel
            }
        }

        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &NSNotification) {
            let state = self.ivars();
            self.refresh(Some(0));
            state.window.center();
            state.window.makeKeyAndOrderFront(None);
            state.window.makeFirstResponder(Some(&state.text));
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, window: &NSWindow) -> bool {
            self.allow_close(window)
        }

        #[unsafe(method(windowWillClose:))]
        fn closed(&self, _: &NSNotification) {
            self.stop_timer();
            let app = NSApplication::sharedApplication(self.mtm());
            if app.isRunning() {
                app.stop(None);
            }
        }
    }

    unsafe impl NSTextStorageDelegate for Delegate {
        #[unsafe(method(textStorage:willProcessEditing:range:changeInLength:))]
        fn edited(&self, _: &NSTextStorage, mask: NSTextStorageEditActions, range: NSRange, delta: isize) {
            let state = self.ivars();
            if state.rendering.get() || !mask.contains(NSTextStorageEditActions::EditedCharacters) {return;}
            let next = span(range).and_then(|r| Change::extend(state.change.take(), r, delta));
            if next.is_none() {state.invalid.set(true);}
            state.change.set(next);
        }
    }

    unsafe impl NSTextDelegate for Delegate {
        #[unsafe(method(textDidChange:))]
        fn changed(&self, _: &NSNotification) {
            self.sync();
        }
    }

    unsafe impl NSTextViewDelegate for Delegate {
        #[unsafe(method(textView:doCommandBySelector:))]
        fn command(&self, view: &NSTextView, command: Sel) -> bool {
            if (command == sel!(deleteBackward:) || command == sel!(deleteForward:))
                && !view.hasMarkedText() && view.selectedRanges().count() > 1 {
                self.delete();
                true
            } else {
                false
            }
        }
    }

    impl Delegate {
        #[unsafe(method(performAction:))]
        fn action(&self, sender: &NSMenuItem) {
            if !self.sync() {return;}
            let state = self.ivars();
            match sender.tag() {
                SAVE => {self.save();}
                IMPORT => self.import(),
                UNDO | REDO => {
                    let caret = state.text.selectedRange().location;
                    let changed = state.editor.borrow_mut().history(sender.tag()==REDO);
                    if changed {self.refresh(Some(caret)); self.dirty();}
                }
                COPY | CUT => {
                    if self.copy(sender.tag()==CUT) && sender.tag()==CUT { self.delete(); }
                }
                DELETE => self.delete(),
                CLOSE => state.window.performClose(None),
                // Standard responder actions with nil sender.
                SELECT_ALL => unsafe {state.text.selectAll(None)},
                PASTE => self.paste(),
                _ => {}
            }
        }

        #[unsafe(method(importTick:))]
        fn import_tick(&self, _: &NSTimer) {
            self.drain_imports();
        }
    }
);

fn span(range: NSRange) -> Option<Range<usize>> {
    Some(range.location..range.location.checked_add(range.length)?)
}

impl Delegate {
    fn allow_close(&self, window: &NSWindow) -> bool {
        if !self.sync() {
            return false;
        }
        if !window.isDocumentEdited() {
            return true;
        }
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(ns_string!("保存对实验副本的更改？"));
        alert.addButtonWithTitle(ns_string!("保存"));
        alert.addButtonWithTitle(ns_string!("取消"));
        alert.addButtonWithTitle(ns_string!("不保存"));
        match alert.runModal() {
            1000 => self.save(),
            1002 => true,
            _ => false,
        }
    }

    fn status(&self, message: &str) {
        self.ivars()
            .window
            .setTitle(&NSString::from_str(&format!("DeskNote · T02  {message}")));
    }

    fn dirty(&self) {
        self.ivars().window.setDocumentEdited(true);
        self.status(if self.ivars().editor.borrow().busy() {
            "正在导入…"
        } else {
            "未保存"
        });
    }

    fn refresh(&self, caret: Option<usize>) {
        let state = self.ivars();
        let selected = state.text.selectedRanges();
        state.rendering.set(true);
        let rendered = crate::render::attributed(
            state.editor.borrow().document(),
            &state.lab.borrow().store,
            self.mtm(),
        );
        state.storage.setAttributedString(&rendered);
        let length = state.storage.length();
        if caret.is_none()
            && selected.iter().all(|v| {
                // Values returned by selectedRanges contain NSRange.
                span(unsafe { v.rangeValue() }).is_some_and(|r| r.end <= length)
            })
        {
            state.text.setSelectedRanges(&selected);
        } else {
            let range = NSRange::new(state.editor.borrow().safe_caret(caret.unwrap_or(length)), 0);
            state.text.setSelectedRange(range);
            state.text.scrollRangeToVisible(range);
        }
        state.rendering.set(false);
    }

    fn sync(&self) -> bool {
        let state = self.ivars();
        if state.rendering.get() || state.text.hasMarkedText() {
            return false;
        }
        let change = state.change.take();
        if !state.invalid.replace(false) {
            let Some(edit) = change else {
                return true;
            };
            if edit.after.end <= state.storage.length() {
                let native = NSRange::new(edit.after.start, edit.after.len());
                let inserted = state
                    .storage
                    .attributedSubstringFromRange(native)
                    .string()
                    .to_string();
                let committed = state.editor.borrow_mut().commit(edit.before, &inserted);
                if committed.is_some() {
                    self.dirty();
                    return true;
                }
            }
        }
        self.refresh(None);
        self.status("无法识别这次编辑，已还原");
        false
    }

    fn selection(&self) -> Option<Vec<Range<usize>>> {
        self.ivars()
            .text
            .selectedRanges()
            .iter()
            .map(|r| span(unsafe { r.rangeValue() }))
            .collect()
    }

    fn copy(&self, cutting: bool) -> bool {
        let Some(ranges) = self.selection() else {
            return false;
        };
        let data = self.ivars().editor.borrow().copy(&ranges);
        let Some((html, plain)) = data else {
            self.status("检查选区并等待导入完成");
            return false;
        };
        // The lab does not yet export attachment files for external programs.
        if cutting && (html.contains("<img ") || html.contains("data-file=\"")) {
            self.status("实验窗口仅支持复制媒体，原文已保留");
            return false;
        }
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // Both constants are immutable AppKit pasteboard types.
        let complete = unsafe {
            board.setData_forType(
                Some(&NSData::with_bytes(html.as_bytes())),
                NSPasteboardTypeHTML,
            ) && board.setString_forType(&NSString::from_str(&plain), NSPasteboardTypeString)
        };
        if complete {
            self.ivars()
                .own_clipboard
                .replace(Some((board.changeCount(), html)));
        } else {
            self.status("复制失败，已保留原文");
        }
        complete
    }

    fn paste(&self) {
        let state = self.ivars();
        let sequence = NSPasteboard::generalPasteboard().changeCount();
        let own = state
            .own_clipboard
            .borrow()
            .as_ref()
            .filter(|(written, _)| *written == sequence && sequence != 0)
            .map(|(_, html)| html.clone());
        if let Some(html) = own {
            let Some(at) = span(state.text.selectedRange()) else {
                return;
            };
            let caret = state.editor.borrow_mut().paste_own(at, &html);
            if let Some(caret) = caret {
                self.refresh(Some(caret));
                self.dirty();
            }
        } else {
            // Unrelated pasteboards may contain untrusted HTML or file references.
            unsafe { state.text.pasteAsPlainText(None) };
        }
    }

    fn delete(&self) {
        let Some(ranges) = self.selection() else {
            return;
        };
        let caret = self.ivars().editor.borrow_mut().delete(&ranges);
        if let Some(caret) = caret {
            self.refresh(Some(caret));
            self.dirty();
        }
    }

    fn save(&self) -> bool {
        let state = self.ivars();
        if !self.sync() {
            return false;
        }
        if state.editor.borrow().busy() {
            self.status("附件仍在导入，请稍后保存");
            return false;
        }
        let result = state
            .lab
            .borrow_mut()
            .save(state.editor.borrow().document());
        match result {
            Ok(()) => {
                state.window.setDocumentEdited(false);
                self.status("已保存实验副本");
                true
            }
            Err(error) => {
                self.status(&error);
                false
            }
        }
    }

    fn import(&self) {
        let state = self.ivars();
        let Some(at) = span(state.text.selectedRange()) else {
            return;
        };
        let pdf = state.lab.borrow().pdf();
        let cache = state.lab.borrow().store.cache_dir().to_owned();
        let job = state
            .editor
            .borrow_mut()
            .begin(at, "正在导入报告.pdf".into());
        let Some((ticket, caret)) = job else {
            return;
        };
        self.refresh(Some(caret));
        self.dirty();
        let tx = state.sender.clone();
        std::thread::spawn(move || {
            // A deterministic IME race window, specific to this experiment.
            std::thread::sleep(Duration::from_secs(4));
            let result = prepare_import(&pdf, true, false)
                .and_then(|prepared| import_media(&cache, &prepared, &mut |_, _| {}));
            let _ = tx.send((ticket, result));
        });
        if state.timer.borrow().is_none() {
            // This selector accepts exactly one NSTimer. Stop on close or completion.
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    0.1,
                    self,
                    sel!(importTick:),
                    None,
                    true,
                )
            };
            state.timer.replace(Some(timer));
        }
    }

    fn drain_imports(&self) {
        // Do not drain the queue, replace storage or change selection
        // while the input method owns an unfinished composition.
        if !self.sync() {
            return;
        }
        let state = self.ivars();
        for (ticket, result) in state.receiver.try_iter() {
            let error = result.as_ref().err().cloned();
            let removed = error
                .as_ref()
                .and_then(|_| state.editor.borrow().pending_location(ticket));
            let changed = state.editor.borrow_mut().complete(ticket, result.ok());
            if changed {
                let caret = removed.map(|index| {
                    let at = state.text.selectedRange().location;
                    at - usize::from(at > index)
                });
                self.refresh(caret);
                self.dirty();
                if let Some(error) = error {
                    self.status(&error);
                }
            }
        }
        if !state.editor.borrow().busy() {
            self.stop_timer();
        }
    }

    fn stop_timer(&self) {
        let timer = self.ivars().timer.take();
        if let Some(timer) = timer {
            timer.invalidate();
        }
    }
}

const CLOSE: isize = 1;
const SAVE: isize = 2;
const IMPORT: isize = 3;
const UNDO: isize = 4;
const REDO: isize = 5;
const COPY: isize = 6;
const CUT: isize = 7;
const DELETE: isize = 8;
const SELECT_ALL: isize = 9;
const PASTE: isize = 10;

fn menu(delegate: &Delegate) -> Retained<NSMenu> {
    let mtm = delegate.mtm();
    let bar = NSMenu::new(mtm);
    let groups: &[(&str, &[(&str, &str, isize)])] = &[
        ("DeskNote", &[("退出实验窗口", "q", CLOSE)]),
        (
            "文件",
            &[
                ("保存实验副本", "s", SAVE),
                ("导入样例 PDF", "i", IMPORT),
                ("关闭", "w", CLOSE),
            ],
        ),
        (
            "编辑",
            &[
                ("撤销", "z", UNDO),
                ("重做", "z", REDO),
                ("剪切", "x", CUT),
                ("复制", "c", COPY),
                ("粘贴", "v", PASTE),
                ("删除选区", "", DELETE),
                ("全选", "a", SELECT_ALL),
            ],
        ),
    ];
    for &(title, commands) in groups {
        let name = NSString::from_str(title);
        let root = NSMenuItem::new(mtm);
        root.setTitle(&name);
        let submenu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &name);
        for &(label, key, tag) in commands {
            // Every action is bound to the retained delegate, with an NSMenuItem sender.
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(label),
                    Some(sel!(performAction:)),
                    &NSString::from_str(key),
                )
            };
            item.setTag(tag);
            if tag == REDO || tag == IMPORT {
                item.setKeyEquivalentModifierMask(
                    NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                );
            }
            unsafe { item.setTarget(Some(delegate)) };
            submenu.addItem(&item);
        }
        if title == "编辑" {
            // Use the same guarded actions for keyboard and context menu cuts.
            unsafe { delegate.ivars().text.setMenu(Some(&submenu)) };
        }
        root.setSubmenu(Some(&submenu));
        bar.addItem(&root);
    }
    bar
}

pub fn run(path: &Path, smoke: bool) -> Result<(), String> {
    if !smoke {
        return session(path, false).map(|_| ());
    }
    // A process exit can conceal a retained window or an NSTimer cycle.
    // Drop local owners and deferred Cocoa references before each observation.
    for round in 1..=3 {
        let probe = autoreleasepool(|_| session(path, true))?.ok_or("未建立释放检查")?;
        probe.check(round)?;
    }
    println!("AppKit T02 三轮检查通过。真人输入法、焦点切换和内存仍需实测。");
    Ok(())
}

struct ReleaseProbe {
    delegate: Weak<Delegate>,
    window: Weak<NSWindow>,
    view: Weak<NSTextView>,
    storage: Weak<NSTextStorage>,
}

impl ReleaseProbe {
    fn check(&self, round: usize) -> Result<(), String> {
        // AppKit can defer cleanup to the next main run loop turn.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let alive = [
                ("Delegate", self.delegate.load().is_some()),
                ("NSWindow", self.window.load().is_some()),
                ("NSTextView", self.view.load().is_some()),
                ("NSTextStorage", self.storage.load().is_some()),
            ];
            if alive.iter().all(|(_, retained)| !retained) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                let names: Vec<_> = alive
                    .into_iter()
                    .filter_map(|(name, alive)| alive.then_some(name))
                    .collect();
                return Err(format!(
                    "第 {round} 轮关窗后两秒仍存活的对象为 {}",
                    names.join(", ")
                ));
            }
            autoreleasepool(|_| {
                NSRunLoop::currentRunLoop()
                    .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
            });
        }
    }
}

fn session(path: &Path, smoke: bool) -> Result<Option<ReleaseProbe>, String> {
    let (lab, doc) = Lab::open(path)?;
    let mtm = MainThreadMarker::new().ok_or("需要在主线程运行")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    // Retained by State. Closing must not cause a second release.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(780., 645.)),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(ns_string!("DeskNote · T02 实验副本"));
    let scroll = NSTextView::scrollableTextView(mtm);
    scroll.setHasVerticalScroller(true);
    window.setContentView(Some(&scroll));
    let text = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .ok_or("无法建立原生文本视图")?;
    text.setRichText(true);
    text.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(16.0)));
    text.setTextColor(Some(&objc2_app_kit::NSColor::textColor()));
    text.setImportsGraphics(false);
    text.setUsesFontPanel(false);
    text.setAllowsUndo(false);
    text.setTextContainerInset(NSSize::new(18., 18.));
    // The storage is retained here and never accessed off the main thread.
    let storage = unsafe { text.textStorage() }.ok_or("无法读取原生文本存储")?;
    let (sender, receiver) = mpsc::channel();
    let allocated = Delegate::alloc(mtm).set_ivars(State {
        lab: RefCell::new(lab),
        editor: RefCell::new(Editor::new(doc, 1, 1)),
        window,
        text,
        storage,
        change: Cell::new(None),
        invalid: Cell::new(false),
        rendering: Cell::new(false),
        sender,
        receiver,
        timer: RefCell::new(None),
        own_clipboard: RefCell::new(None),
    });
    let delegate: Retained<Delegate> = unsafe { msg_send![super(allocated), init] };
    let state = delegate.ivars();
    state
        .window
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    state
        .text
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    state
        .storage
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setMainMenu(Some(&menu(&delegate)));
    let result = if smoke {
        let checked = smoke_test(&delegate);
        // The smoke session only holds unsaved synthetic changes. Close without
        // prompting and run the normal windowWillClose cleanup.
        state.window.close();
        checked.map(|_| {
            Some(ReleaseProbe {
                delegate: Weak::from_retained(&delegate),
                window: Weak::from_retained(&state.window),
                view: Weak::from_retained(&state.text),
                storage: Weak::from_retained(&state.storage),
            })
        })
    } else {
        app.run();
        Ok(None)
    };
    delegate.stop_timer();
    app.setMainMenu(None);
    app.setDelegate(None);
    state.storage.setDelegate(None);
    state.text.setDelegate(None);
    state.window.setDelegate(None);
    result
}

/// Exercise actual TextKit storage, attributed attachments and delegate callbacks
/// in a Mac GUI session. A programmatic marked string is not an IME usability test.
/// Does not write the system pasteboard or save over the isolated note.
fn smoke_test(delegate: &Delegate) -> Result<(), String> {
    let state = delegate.ivars();
    delegate.refresh(Some(0));
    let before = state.editor.borrow().document().to_html();
    if !before.starts_with("<p><strong>说明 A</strong>") {
        return Err("自动检查需要全新的 T02 实验副本".into());
    }
    let text = &state.text;
    let original = state.storage.string().to_string();
    if original.matches('\u{fffc}').count() != 3 || !original.contains('\u{2028}') {
        return Err("图片、文件卡片或软换行的映射错误".into());
    }
    let end = state.storage.length();
    let (ticket, _) = state
        .editor
        .borrow_mut()
        .begin(end..end, "报告.pdf".into())
        .ok_or("占位失败")?;
    delegate.refresh(Some(4));
    let prepared = prepare_import(&state.lab.borrow().pdf(), true, false)?;
    let pdf = import_media(
        state.lab.borrow().store.cache_dir(),
        &prepared,
        &mut |_, _| {},
    )?;
    // Both arguments are NSString objects and use valid UTF-16 ranges in T02.
    unsafe {
        text.setMarkedText_selectedRange_replacementRange(
            ns_string!("bei"),
            NSRange::new(3, 0),
            NSRange::new(4, 0),
        );
    }
    state
        .sender
        .send((ticket, Ok(pdf)))
        .map_err(|_| "导入队列已关闭")?;
    delegate.drain_imports();
    if !text.hasMarkedText()
        || !state.editor.borrow().busy()
        || state.editor.borrow().document().full_text().contains("bei")
    {
        return Err("组合文字期间发生提前提交".into());
    }
    unsafe {
        text.insertText_replacementRange(ns_string!("北京"), text.markedRange());
    }
    delegate.drain_imports();
    let html = state.editor.borrow().document().to_html();
    if !html.starts_with("<p><strong>说明 A北京</strong>")
        || html.matches("北京").count() != 1
        || html.contains("pending/")
        || html.matches("data-file=").count() != 3
    {
        return Err("组合提交、格式或 PDF 回填不符合预期".into());
    }
    for _ in 0..2 {
        if !state.editor.borrow_mut().history(false) {
            return Err("撤销记录缺失".into());
        }
    }
    delegate.refresh(Some(0));
    if state.editor.borrow().document().to_html() != before
        || state.storage.string().to_string() != original
    {
        return Err("撤销后内容与 T02 不同".into());
    }
    // Two disjoint selections in different paragraphs. Read the real native
    // ranges, but keep the selection payload off the user's pasteboard.
    let first = "😀e\u{301}\u{fffc}";
    let (left, _) = original
        .split_once(first)
        .ok_or("缺少表情、组合字符或图片")?;
    let (right, _) = original.rsplit_once('\u{fffc}').ok_or("缺少文件卡片")?;
    let a = NSRange::new(left.encode_utf16().count(), first.encode_utf16().count());
    let b = NSRange::new(right.encode_utf16().count(), 1);
    if a.location + a.length >= b.location {
        return Err("T02 多选范围不正确".into());
    }
    // Both non-overlapping ranges are inside the restored storage.
    let ranges = unsafe {
        NSArray::from_retained_slice(&[NSValue::valueWithRange(a), NSValue::valueWithRange(b)])
    };
    text.setSelectedRanges(&ranges);
    let selected = delegate.selection().ok_or("无法读取原生选区")?;
    let (copied, plain) = state
        .editor
        .borrow()
        .copy(&selected)
        .ok_or("多选复制失败")?;
    if selected.len() != 2
        || plain != "😀e\u{301}"
        || copied.matches("<img ").count() != 1
        || copied.matches("data-file=").count() != 1
        || copied.find("<img ") >= copied.find("data-file=")
    {
        return Err("多选复制丢失内容或顺序错误".into());
    }
    delegate.delete();
    let remaining = state.storage.string().to_string();
    if remaining.contains('😀')
        || remaining.matches('\u{fffc}').count() != 1
        || !state.editor.borrow_mut().history(false)
    {
        return Err("多选删除或撤销失败".into());
    }
    delegate.refresh(Some(0));
    if state.editor.borrow().document().to_html() != before
        || state.storage.string().to_string() != original
    {
        return Err("多选删除后一次撤销未恢复原文".into());
    }
    Ok(())
}
