//! Main-thread presentation only. Attachment identity and file references stay in NoteDoc.
use desknote_core::attachments::AttachmentStore;
use desknote_core::document::{Cell, Marks, Media, NoteDoc};
use objc2::{AnyThread, MainThreadMarker, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{
    NSAttributedStringAttachmentConveniences, NSAttributedStringNSStringDrawing, NSBezierPath,
    NSBitmapFormat, NSBitmapImageRep, NSColor, NSCompositingOperation, NSDeviceRGBColorSpace,
    NSFont, NSFontAttributeName, NSFontManager, NSFontTraitMask, NSForegroundColorAttributeName,
    NSGraphicsContext, NSImage, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSRectFillUsingOperation, NSStrikethroughStyleAttributeName,
    NSTextAttachment, NSTextAttachmentCell, NSToolTipAttributeName, NSUnderlineStyleAttributeName,
};
use objc2_foundation::{
    NSAttributedString, NSMutableAttributedString, NSNumber, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};

pub fn attributed(
    doc: &NoteDoc,
    store: &AttachmentStore,
    mtm: MainThreadMarker,
) -> Retained<NSMutableAttributedString> {
    let result = NSMutableAttributedString::new();
    let mut text = String::new();
    let mut marks = Marks::default();
    result.beginEditing();
    for p in 0..doc.paragraph_count() {
        if p != 0 {
            text.push('\n');
        }
        for cell in doc.paragraph_cells(p).unwrap_or_default() {
            match cell {
                Cell::Text(ch, next, _) => {
                    if *next != marks {
                        flush(&result, &mut text, marks, mtm);
                        marks = *next;
                    }
                    text.push(if *ch == '\n' { '\u{2028}' } else { *ch });
                }
                Cell::Media(media, _) => {
                    flush(&result, &mut text, marks, mtm);
                    attach(&result, media, store, mtm);
                }
            }
        }
    }
    flush(&result, &mut text, marks, mtm);
    result.endEditing();
    result
}

fn flush(
    result: &NSMutableAttributedString,
    text: &mut String,
    marks: Marks,
    mtm: MainThreadMarker,
) {
    if text.is_empty() {
        return;
    }
    let run = NSMutableAttributedString::from_nsstring(&NSString::from_str(text));
    let range = NSRange::new(0, run.length());
    let mut font = if marks.bold() {
        NSFont::boldSystemFontOfSize(16.0)
    } else {
        NSFont::systemFontOfSize(16.0)
    };
    if marks.italic() {
        font = NSFontManager::sharedFontManager(mtm)
            .convertFont_toHaveTrait(&font, NSFontTraitMask::ItalicFontMask);
    }
    // SAFETY: ranges use NSString's UTF-16 length. The keys require NSFont, NSColor
    // and NSNumber (NSUnderlineStyleSingle = 1), respectively.
    unsafe {
        run.addAttribute_value_range(NSFontAttributeName, &font, range);
        run.addAttribute_value_range(NSForegroundColorAttributeName, &NSColor::textColor(), range);
        if marks.underline() {
            run.addAttribute_value_range(
                NSUnderlineStyleAttributeName,
                &NSNumber::numberWithInt(1),
                range,
            );
        }
        if marks.strike() {
            run.addAttribute_value_range(
                NSStrikethroughStyleAttributeName,
                &NSNumber::numberWithInt(1),
                range,
            );
        }
    }
    result.appendAttributedString(&run);
    text.clear();
}

fn attach(
    result: &NSMutableAttributedString,
    media: &Media,
    store: &AttachmentStore,
    mtm: MainThreadMarker,
) {
    let (label, image) = match media {
        Media::Image { src, alt } => {
            let name = if alt.is_empty() {
                "图片"
            } else {
                alt.as_str()
            };
            if let Some(image) = thumbnail(store, src) {
                (name.to_owned(), Some(image))
            } else {
                let label = format!("图片不可用 · {name}");
                let image = card(&label, true);
                (label, image)
            }
        }
        Media::File { file, name, .. } => {
            let pending = file.starts_with("pending/");
            let missing = !pending && store.resolve_key(file).is_none();
            let prefix = if pending {
                "导入中"
            } else if missing {
                "文件缺失"
            } else {
                "文件"
            };
            let label = format!("{prefix} · {name}");
            let image = card(&label, missing);
            (label, image)
        }
    };
    let label = NSString::from_str(&label);
    let attachment = NSTextAttachment::new();
    let cell = if let Some(image) = image {
        image.setAccessibilityDescription(Some(&label));
        attachment.setImage(Some(&image));
        attachment.setBounds(NSRect::new(NSPoint::ZERO, image.size()));
        NSTextAttachmentCell::initImageCell(mtm.alloc(), Some(&image))
    } else {
        NSTextAttachmentCell::initTextCell(mtm.alloc(), &label)
    };
    attachment.setAttachmentCell(Some(ProtocolObject::from_ref(&*cell)));
    let offset = result.length();
    result.appendAttributedString(&NSAttributedString::attributedStringWithAttachment(
        &attachment,
    ));
    // SAFETY: attachment convenience appends exactly one U+FFFC. The tooltip is an NSString.
    unsafe {
        result.addAttribute_value_range(NSToolTipAttributeName, &label, NSRange::new(offset, 1));
    }
}

fn bitmap(w: usize, h: usize, format: NSBitmapFormat) -> Option<Retained<NSBitmapImageRep>> {
    // SAFETY: null planes ask AppKit to own a tightly packed, 8-bit RGBA buffer.
    unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), w as isize, h as isize, 8, 4, true, false,
            NSDeviceRGBColorSpace, format, (w * 4) as isize, 32,
        )
    }
}

fn image(rep: &NSBitmapImageRep, size: NSSize) -> Retained<NSImage> {
    rep.setSize(size);
    let image = NSImage::initWithSize(NSImage::alloc(), size);
    image.addRepresentation(rep);
    image
}

fn thumbnail(store: &AttachmentStore, src: &str) -> Option<Retained<NSImage>> {
    // Keep a 2x thumbnail at most, never the full-size original in text storage.
    let (pixels, [w, h]) = store.load_thumbnail(src, 400, 256)?;
    let rep = bitmap(w, h, NSBitmapFormat::AlphaNonpremultiplied)?;
    let dst = rep.bitmapData();
    if dst.is_null() || rep.bytesPerRow() != (w * 4) as isize {
        return None;
    }
    // SAFETY: the freshly allocated bitmap and RgbaImage both hold w × h × 4
    // bytes in independent contiguous storage, and rep is still private.
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_raw().as_ptr(), dst, w * h * 4) };
    let scale = (w as f64 / 200.0).max(h as f64 / 128.0).max(1.0);
    Some(image(&rep, NSSize::new(w as f64 / scale, h as f64 / scale)))
}

fn card(label: &str, missing: bool) -> Option<Retained<NSImage>> {
    let title = NSMutableAttributedString::from_nsstring(&NSString::from_str(label));
    let range = NSRange::new(0, title.length());
    let style = NSMutableParagraphStyle::new();
    style.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let color = if missing {
        NSColor::systemRedColor()
    } else {
        NSColor::labelColor()
    };
    // SAFETY: font, color and paragraph style are valid AppKit attribute values.
    unsafe {
        title.addAttribute_value_range(NSFontAttributeName, &NSFont::systemFontOfSize(27.0), range);
        title.addAttribute_value_range(NSForegroundColorAttributeName, &color, range);
        title.addAttribute_value_range(NSParagraphStyleAttributeName, &style, range);
    }
    let width = (title.size().width.ceil() + 40.0).clamp(128.0, 632.0);
    let rep = bitmap(width as usize, 56, NSBitmapFormat::empty())?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    let previous = NSGraphicsContext::currentContext();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let bounds = NSRect::new(NSPoint::ZERO, NSSize::new(width, 56.0));
    NSRectFillUsingOperation(bounds, NSCompositingOperation::Clear);
    NSColor::controlBackgroundColor().setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, 15.0, 15.0).fill();
    title.drawInRect(NSRect::new(
        NSPoint::new(20.0, 9.0),
        NSSize::new(width - 40.0, 38.0),
    ));
    NSGraphicsContext::setCurrentContext(previous.as_deref());
    Some(image(&rep, NSSize::new(width / 2.0, 28.0)))
}
