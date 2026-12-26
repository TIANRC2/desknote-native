//! Stage 2 edits a private sibling of a replay fixture. Never read the
//! application's data root, the user's settings, or a linked original.

use desknote_core::attachments::{AttachmentStore, referenced_keys, valid_key_text};
use desknote_core::document::{Cell, Media, NoteDoc};
use serde_json::Value;
use std::error::Error;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const VERSION: &str = "desknote-v0.6.13-replay-1";
const MARKER: &str = ".desknote-editor-lab";
const NOTE: &str = "notes/T02.html";
const PDF: &str = "T09/报告.pdf";
const CACHE: &str = "home/Library/Application Support/com.desknote.app/files";
type LabResult<T> = Result<T, Box<dyn Error>>;

pub struct Lab {
    pub store: AttachmentStore,
    root: PathBuf,
    pdf: PathBuf,
    saved: String,
}

fn workspace(replay: &Path) -> LabResult<PathBuf> {
    let mut name = replay.file_name().ok_or("请指定隔离样例目录")?.to_owned();
    name.push("-macos-lab");
    Ok(replay.with_file_name(name))
}

// Only access fixed fixture names and validated content keys. Ignore profile
// paths in the input settings/index, which may point outside the replay.
fn read_input(replay: &Path, name: &str) -> LabResult<Vec<u8>> {
    let path = replay.join(name).canonicalize()?;
    if !path.starts_with(replay) {
        return Err("样例文件越出隔离目录".into());
    }
    Ok(fs::read(path)?)
}

fn sample(replay: &Path, files: &Value, name: &str) -> LabResult<Vec<u8>> {
    let bytes = read_input(replay, name)?;
    if files[name]["bytes"].as_u64() != Some(bytes.len() as u64) {
        return Err(format!("样例与清单不符 {name}").into());
    }
    Ok(bytes)
}

fn lock_workspace(root: &Path) -> LabResult<fs::File> {
    let paths = [
        MARKER,
        "notes",
        NOTE,
        "data",
        "data/files",
        "data/attachments.json",
    ];
    if root.is_symlink() || paths.iter().any(|name| root.join(name).is_symlink()) {
        return Err("实验目录不接受符号链接".into());
    }
    let settings = root.join("data/settings.json");
    if settings.is_symlink()
        || settings.try_exists()?
        || fs::read(root.join(MARKER))? != VERSION.as_bytes()
    {
        return Err("不是受支持的实验副本，请改用新的样例目录".into());
    }
    // Serialize index reconciliation and note replacement across lab processes.
    let marker = fs::File::options()
        .read(true)
        .write(true)
        .open(root.join(MARKER))?;
    marker
        .try_lock()
        .map_err(|_| "实验副本正在使用，请稍后再试")?;
    Ok(marker)
}

fn check_media(doc: &NoteDoc, store: &AttachmentStore) -> LabResult<()> {
    for paragraph in 0..doc.paragraph_count() {
        for cell in doc.paragraph_cells(paragraph).unwrap_or_default() {
            let key = match cell {
                Cell::Text(..) => continue,
                Cell::Media(Media::Image { src, .. }, _) if src.starts_with("data:image/") => {
                    continue;
                }
                Cell::Media(Media::Image { src, .. }, _) => {
                    src.strip_prefix("attachment://").unwrap_or(src)
                }
                Cell::Media(Media::File { file, .. }, _) => file.as_str(),
            };
            if key.starts_with("pending/") {
                return Err("附件仍在导入，请稍后保存".into());
            }
            if !valid_key_text(key) || !store.cache_dir().join(key).symlink_metadata()?.is_file() {
                return Err("实验副本中有不可用的附件".into());
            }
        }
    }
    Ok(())
}

impl Lab {
    pub fn open(replay: &Path) -> Result<(Self, NoteDoc), String> {
        Self::open_inner(replay).map_err(|e| e.to_string())
    }

    fn open_inner(replay: &Path) -> LabResult<(Self, NoteDoc)> {
        let replay = replay.canonicalize()?;
        let manifest: Value = serde_json::from_slice(&read_input(&replay, "manifest.json")?)?;
        if manifest["version"] != VERSION {
            return Err("样例版本不符，请用 replay.py create 生成隔离样例".into());
        }
        let files = &manifest["files"];
        if !sample(&replay, files, PDF)?.starts_with(b"%PDF-") {
            return Err("样例 PDF 不可用".into());
        }
        let root = workspace(&replay)?;
        let data = root.join("data");
        let path = root.join(NOTE);
        if !root.try_exists()? {
            let html = String::from_utf8(sample(&replay, files, NOTE)?)?;
            fs::create_dir(&root)?;
            fs::create_dir(root.join("notes"))?;
            let mut store = AttachmentStore::open(&data)?;
            for key in referenced_keys(&html) {
                let bytes = sample(&replay, files, &format!("{CACHE}/{key}"))?;
                if store.import_bytes(&bytes)? != key {
                    return Err("样例附件内容与缓存键不符".into());
                }
            }
            check_media(&NoteDoc::from_html(&html), &store)?;
            fs::File::create_new(&path)?.write_all(html.as_bytes())?;
            store.sync_note(&path, &html)?;
            // Only a fully seeded directory can be reused on later runs.
            fs::File::create_new(root.join(MARKER))?.write_all(VERSION.as_bytes())?;
        }
        let _guard = lock_workspace(&root)?;
        let saved = fs::read_to_string(&path)?;
        let doc = NoteDoc::from_html(&saved);
        let mut store = AttachmentStore::open(&data)?;
        check_media(&doc, &store)?;
        // The HTML is authoritative after an interruption between index and
        // note renames. No cache pruning takes place in the lab.
        store.sync_note(&path, &saved)?;
        Ok((
            Self {
                store,
                root,
                pdf: replay.join(PDF),
                saved,
            },
            doc,
        ))
    }

    pub fn pdf(&self) -> PathBuf {
        self.pdf.clone()
    }

    pub fn save(&mut self, doc: &NoteDoc) -> Result<(), String> {
        self.save_inner(doc).map_err(|e| e.to_string())
    }

    fn save_inner(&mut self, doc: &NoteDoc) -> LabResult<()> {
        let _guard = lock_workspace(&self.root)?;
        check_media(doc, &self.store)?;
        let path = self.root.join(NOTE);
        let html = doc.to_html();
        let temp = path.with_extension(format!("html.{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&temp)?;
        let commit = (|| -> LabResult<()> {
            file.write_all(html.as_bytes())?;
            file.sync_all()?;
            drop(file);
            if fs::read_to_string(&path)? != self.saved {
                return Err("实验便笺已被其他窗口修改，请重新打开".into());
            }
            self.store.sync_note(&path, &html)?;
            if let Err(error) = fs::rename(&temp, &path) {
                self.store.sync_note(&path, &self.saved)?;
                return Err(error.into());
            }
            self.saved = html;
            Ok(())
        })();
        if commit.is_err() {
            let _ = fs::remove_file(temp);
        }
        commit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    // Use a fresh sibling for each test, even if the input fixture is supplied.
    fn fixture(real: bool) -> PathBuf {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("desknote-lab-{}-{id}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let replay = base.join("replay");
        let input = std::env::var_os("DESKNOTE_REPLAY")
            .filter(|_| real)
            .map(PathBuf::from);
        let mut files = serde_json::Map::new();
        let mut add = |name: &str, fallback: &[u8]| {
            let file = replay.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            if let Some(root) = &input {
                fs::copy(root.join(name), &file).unwrap();
            } else {
                fs::write(&file, fallback).unwrap();
            }
            files.insert(
                name.to_owned(),
                serde_json::json!({"bytes": file.metadata().unwrap().len()}),
            );
        };
        add(NOTE, br#"<p>demo<span class="note-file" data-file="a430d84680aabd0b" data-name="a.log">a.log</span></p>"#);
        add(PDF, b"%PDF-demo");
        for key in referenced_keys(&fs::read_to_string(replay.join(NOTE)).unwrap()) {
            add(&format!("{CACHE}/{key}"), b"hello");
        }
        if let Some(root) = &input {
            fs::copy(root.join("manifest.json"), replay.join("manifest.json")).unwrap();
        } else {
            let manifest = serde_json::json!({"version": VERSION, "files": files});
            fs::write(replay.join("manifest.json"), manifest.to_string()).unwrap();
        }
        replay
    }

    #[test]
    fn save_and_reopen_without_modifying_the_source() {
        let replay = fixture(true);
        let old = fs::read(replay.join(NOTE)).unwrap();
        let (mut lab, mut doc) = Lab::open(&replay).unwrap();
        assert!(lab.pdf().is_file());
        let start = doc.caret_at_start();
        doc.insert_html(&start, "<p>新😀</p>").unwrap();
        let pdf = desknote_core::attachments::prepare_import(&lab.pdf(), true, false).unwrap();
        let imported =
            desknote_core::attachments::import_media(lab.store.cache_dir(), &pdf, &mut |_, _| {})
                .unwrap();
        doc.insert_media(&start, imported).unwrap();
        lab.save(&doc).unwrap();
        let (_, reopened) = Lab::open(&replay).unwrap();
        assert_eq!(reopened.to_html(), doc.to_html());
        assert_eq!(fs::read(replay.join(NOTE)).unwrap(), old);
        let pending =
            NoteDoc::from_html(r#"<p><span class="note-file" data-file="pending/1/0"></span></p>"#);
        assert!(lab.save(&pending).is_err());
        assert_eq!(
            fs::read_to_string(lab.root.join(NOTE)).unwrap(),
            doc.to_html()
        );
        lab.save(&NoteDoc::from_html("<p>pending/ 是普通文本</p>"))
            .unwrap();
        let index: Value =
            serde_json::from_slice(&fs::read(lab.root.join("data/attachments.json")).unwrap())
                .unwrap();
        assert!(index["notes"].as_object().unwrap().is_empty());
        fs::remove_dir_all(replay.parent().unwrap()).unwrap();
    }

    #[test]
    fn invalid_index_cannot_replace_a_saved_note() {
        let replay = fixture(false);
        let (mut lab, doc) = Lab::open(&replay).unwrap();
        let index = lab.root.join("data/attachments.json");
        fs::write(&index, "{").unwrap();
        assert!(lab.save(&NoteDoc::empty()).is_err());
        assert!(Lab::open(&replay).is_err());
        assert_eq!(fs::read_to_string(index).unwrap(), "{");
        assert_eq!(
            fs::read(lab.root.join(NOTE)).unwrap(),
            fs::read(replay.join(NOTE)).unwrap()
        );
        assert!(!doc.full_text().is_empty());
        fs::remove_dir_all(replay.parent().unwrap()).unwrap();
    }

    #[test]
    fn stale_window_and_unexpected_settings_cannot_redirect_writes() {
        let replay = fixture(false);
        let (mut first, _) = Lab::open(&replay).unwrap();
        let (mut second, _) = Lab::open(&replay).unwrap();
        first.save(&NoteDoc::from_html("<p>new</p>")).unwrap();
        assert!(second.save(&NoteDoc::empty()).is_err());
        fs::write(first.root.join("data/settings.json"), "{}").unwrap();
        assert!(Lab::open(&replay).is_err());
        assert!(first.save(&NoteDoc::empty()).is_err());
        assert_eq!(
            fs::read_to_string(first.root.join(NOTE)).unwrap(),
            "<p>new</p>"
        );
        fs::remove_dir_all(replay.parent().unwrap()).unwrap();
    }

    #[test]
    fn unknown_output_or_replay_version_is_rejected() {
        let replay = fixture(false);
        let root = workspace(&replay).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("untouched"), b"user").unwrap();
        assert!(Lab::open(&replay).is_err());
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        fs::write(replay.join("manifest.json"), r#"{"version":"old"}"#).unwrap();
        assert!(Lab::open(&replay).err().unwrap().contains("版本"));
        fs::remove_dir_all(replay.parent().unwrap()).unwrap();
    }
}
