#[derive(Clone, Debug, PartialEq)]
pub struct ClipFile {
    pub name: String,
    pub file: String,
}

/// One step of a multi-step paste, produced in document order at copy time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipboardSegment {
    pub html: String,
    pub text: String,
    pub images: Vec<String>,
    pub files: Vec<ClipFile>,
    pub end: bool,
}
