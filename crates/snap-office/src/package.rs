use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Write as _};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};
use snap_types::{CapturedFrameMeta, SnapError};
use tempfile::NamedTempFile;
use zip::{write::FileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::naming_sink::expand_tokens;
use crate::ooxml::{child, declare, insert, parse, raw, Relationships, SHEET, TYPES, WORD};
use crate::placement::{operation_id, valid_id, Version};
use crate::{
    excel_ooxml, word_ooxml, InsertLocation, InsertReceipt, OfficeRoute, OfficeTarget,
    PlacementPlan,
};

pub(crate) const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(crate) const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

pub(crate) fn error(e: impl Display) -> SnapError {
    SnapError::OfficeWriteFailed(e.to_string())
}

pub(crate) fn xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => (),
            _ => out.push(c),
        }
    }
    out
}

// Media IDs are one-based insertion ordinals, independent of sequence gaps or resets.
#[derive(PartialEq, Eq)]
pub(crate) struct Shot {
    pub seq: u32,
    pub logical_slot: u32,
    pub op_id: String,
    pub width: u32,
    pub height: u32,
    pub title: String,
    date: String,
    time: String,
}

impl Shot {
    pub fn new(meta: &CapturedFrameMeta, seq: u32) -> Self {
        Self {
            seq,
            logical_slot: 0,
            op_id: String::new(),
            width: meta.width_px,
            height: meta.height_px,
            title: meta.window_title.clone(),
            date: meta.date_ymd.clone(),
            time: meta.timestamp_hms.clone(),
        }
    }

    fn from_json(mut value: Value, ordinal: u32, explicit: bool) -> Result<Self, SnapError> {
        let seq = serde_json::from_value(value["seq"].take()).map_err(error)?;
        let logical_slot = if explicit {
            serde_json::from_value(value["logical_slot"].take()).map_err(error)?
        } else {
            ordinal
        };
        let op_id = match value.get("op_id") {
            Some(Value::String(id)) if valid_id(id) => id.clone(),
            None if !explicit => operation_id(seq, logical_slot),
            _ => return Err(error("Missing or invalid Office operation ID")),
        };
        Ok(Self {
            seq,
            logical_slot,
            op_id,
            width: serde_json::from_value(value["width"].take()).map_err(error)?,
            height: serde_json::from_value(value["height"].take()).map_err(error)?,
            title: serde_json::from_value(value["title"].take()).map_err(error)?,
            date: serde_json::from_value(value["date"].take()).map_err(error)?,
            time: serde_json::from_value(value["time"].take()).map_err(error)?,
        })
    }

    fn json(&self, explicit: bool) -> Value {
        let mut value = json!({"seq":self.seq, "op_id":self.op_id,"width":self.width, "height":self.height,
               "title":self.title, "date":self.date, "time":self.time});
        if explicit {
            value["logical_slot"] = self.logical_slot.into();
        }
        value
    }

    pub fn tag(&self) -> String {
        format!("SnapMatrix:op={}:slot={}", self.op_id, self.logical_slot)
    }

    pub fn expand(&self, template: &str) -> String {
        expand_tokens(template, |key| {
            Some(match key {
                "seq" => self.seq.to_string(),
                "seq:04d" => format!("{:04}", self.seq),
                "win" => self.title.clone(),
                "date" => self.date.clone(),
                "time" => self.time.clone(),
                "WxH" => format!("{}x{}", self.width, self.height),
                _ => return None,
            })
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Word,
    Excel,
}

impl Format {
    fn paths(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Word => ("word", "word/document.xml", "docProps/snapmatrix_word.json"),
            Self::Excel => ("xl", "xl/workbook.xml", "docProps/snapmatrix_excel.json"),
        }
    }

    fn main_type(self) -> &'static str {
        match self {
            Self::Word => "wordprocessingml.document.main+xml",
            Self::Excel => "spreadsheetml.sheet.main+xml",
        }
    }
}

type Archive = ZipArchive<BufReader<File>>;
// Null means "copy from the prior ZIP". Only parts we actually modify need
// their original XML saved. User content is never treated as owned output.
type Template = BTreeMap<String, Option<String>>;

#[derive(Default)]
struct Existing {
    archive: Option<Archive>,
    template: Template,
    shots: Vec<Shot>,
    signature: Option<Value>,
}

const CONTENT_TYPES: &str = "[Content_Types].xml";
const MIME: &str = "application/vnd.openxmlformats-officedocument.";

fn read_xml(zip: &mut Archive, name: &str) -> Result<String, SnapError> {
    let mut text = String::new();
    zip.by_name(name)
        .map_err(error)?
        .read_to_string(&mut text)
        .map_err(error)?;
    Ok(text)
}

fn validate_template(zip: &mut Archive, format: Format) -> Result<(), SnapError> {
    let (_, main, _) = format.paths();
    let types = read_xml(zip, CONTENT_TYPES)?;
    let doc = parse(&types, TYPES, "Types")?;
    let part = format!("/{main}");
    let mime = format!("{MIME}{}", format.main_type());
    if doc.root_element().children().any(|n| {
        n.has_tag_name("Override")
            && n.attribute("PartName") == Some(part.as_str())
            && n.attribute("ContentType") != Some(mime.as_str())
    }) {
        return Err(error("Unexpected Office document type"));
    }
    let text = read_xml(zip, main)?;
    let (namespace, tag, content) = match format {
        Format::Word => (WORD, "document", "body"),
        Format::Excel => (SHEET, "workbook", "sheets"),
    };
    let doc = parse(&text, namespace, tag)?;
    child(doc.root_element(), content)?;
    if zip
        .file_names()
        .any(|p| p.starts_with("_xmlsignatures/") || p.ends_with("vbaProject.bin"))
    {
        return Err(error(
            "Signed or macro-enabled Office templates are unsupported",
        ));
    }
    if matches!(format, Format::Word) && zip.file_names().any(|p| p == "word/settings.xml") {
        let settings = read_xml(zip, "word/settings.xml")?;
        if parse(&settings, WORD, "settings")?.descendants().any(|n| {
            n.has_tag_name((WORD, "documentProtection"))
                && !matches!(
                    n.attribute((WORD, "enforcement")),
                    Some("0" | "false" | "off")
                )
        }) {
            return Err(error("Protected Word template"));
        }
    }
    // A host may strip the custom manifest on save. Do not adopt those pictures
    // as a fresh, empty template and append a second copy of the same operation.
    let drawings: Vec<_> = zip
        .file_names()
        .filter(|n| {
            *n == "word/document.xml" || (n.starts_with("xl/drawings/") && n.ends_with(".xml"))
        })
        .map(str::to_owned)
        .collect();
    for part in drawings {
        let source = read_xml(zip, &part)?;
        if source.contains("SnapMatrix:op=") {
            return Err(error(
                "Unreconciled live Office operations; verify the document or copy as new",
            ));
        }
    }
    Ok(())
}

fn read_existing(path: &Path, format: Format, for_append: bool) -> Result<Existing, SnapError> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    if for_append {
        use std::os::windows::fs::OpenOptionsExt;
        options.write(true).share_mode(0);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Existing::default()),
        Err(e) => return Err(error(e)),
    };
    #[cfg(not(windows))]
    if for_append {
        file.try_lock().map_err(error)?;
    }
    let (dir, main, manifest) = format.paths();
    let mut zip = ZipArchive::new(BufReader::new(file)).map_err(error)?;
    if zip.file_names().count() != zip.len() {
        return Err(error("Duplicate Office package parts"));
    }
    if !zip.file_names().any(|name| name == manifest) {
        if zip.file_names().any(|name| {
            matches!(
                name,
                "docProps/snapmatrix_word.json" | "docProps/snapmatrix_excel.json"
            )
        }) {
            return Err(error("Mismatched SnapMatrix manifest"));
        }
        validate_template(&mut zip, format)?;
        return Ok(Existing {
            template: zip.file_names().map(|n| (n.to_owned(), None)).collect(),
            archive: Some(zip),
            shots: Vec::new(),
            signature: None,
        });
    }

    let mut data: Value =
        serde_json::from_reader(zip.by_name(manifest).map_err(error)?).map_err(error)?;
    let template: Template = match data["version"].as_u64() {
        Some(1) => BTreeMap::new(),
        Some(2 | 3) => serde_json::from_value(data["template"].take()).map_err(error)?,
        _ => {
            return Err(error(
                "Unsupported SnapMatrix manifest version; target left unchanged",
            ))
        }
    };
    let explicit = data["version"] == 3;
    let signature = data.get("layout_signature").cloned();
    if (explicit && signature.is_none()) || signature.as_ref().is_some_and(|s| !s.is_object()) {
        return Err(error("Invalid manifest layout signature"));
    }
    let shots = data["shots"]
        .as_array()
        .ok_or_else(|| error("Invalid shots list"))?;
    let parts = data["parts"]
        .as_object()
        .ok_or_else(|| error("Invalid parts list"))?;
    // Version 1 tracked XML only. Version 2 tracks the entire archive except
    // the manifest itself, including every untouched template part and PNG.
    let legacy = data["version"] == 1;
    let untracked = if legacy { shots.len() } else { 0 };
    if shots.is_empty()
        || shots.iter().any(|s| !s.is_object())
        || parts.len() + untracked + 1 != zip.len()
        || parts.contains_key(manifest)
        || !parts.contains_key(main)
        || !parts.contains_key(CONTENT_TYPES)
        || (!template.is_empty()
            && (!template.contains_key(main) || !template.contains_key(CONTENT_TYPES)))
        || template.keys().any(|name| !parts.contains_key(name))
        || parts
            .iter()
            .any(|(name, crc)| !zip.by_name(name).is_ok_and(|entry| *crc == entry.crc32()))
    {
        return Err(error(
            "Document changed outside SnapMatrix or has an invalid manifest",
        ));
    }
    let prefix = media_prefix(dir, &template);
    for id in 1..=shots.len() {
        let name = format!("{dir}/media/{prefix}{id:04}.png");
        if (legacy && (parts.contains_key(&name) || zip.by_name(&name).is_err()))
            || (!legacy && !parts.contains_key(&name))
        {
            return Err(error("Missing SnapMatrix image"));
        }
    }
    let shots = shots
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, value)| Shot::from_json(value, index as u32, explicit))
        .collect::<Result<Vec<_>, _>>()?;
    let mut ids = BTreeSet::new();
    if shots.iter().any(|s| {
        s.logical_slot == u32::MAX || !ids.insert(&s.op_id) || s.width == 0 || s.height == 0
    }) || shots
        .windows(2)
        .any(|w| w[0].logical_slot >= w[1].logical_slot)
    {
        return Err(error("Invalid or duplicate manifest slot/operation"));
    }
    Ok(Existing {
        shots,
        signature,
        archive: Some(zip),
        template,
    })
}

fn next(shots: &[Shot]) -> u32 {
    shots.last().map_or(0, |s| s.logical_slot + 1)
}

pub(crate) fn progress(path: &Path, format: Format) -> Result<(u32, u32), SnapError> {
    let shots = read_existing(path, format, false)?.shots;
    let highest = shots.iter().map(|s| s.seq).max().unwrap_or(0);
    Ok((next(&shots), highest))
}

fn check_layout(existing: &Existing, target: OfficeTarget<'_>) -> Result<(), SnapError> {
    if existing
        .signature
        .as_ref()
        .is_some_and(|sig| *sig != target.signature())
    {
        return Err(error(
            "Office layout-version mismatch; copy as new before changing layout",
        ));
    }
    Ok(())
}

pub(crate) fn next_slot(target: OfficeTarget<'_>) -> Result<u32, SnapError> {
    let existing = read_existing(target.path(), target.format(), false)?;
    check_layout(&existing, target)?;
    Ok(next(&existing.shots))
}

#[cfg(windows)]
pub(crate) fn live_tags(target: OfficeTarget<'_>) -> Result<Vec<String>, SnapError> {
    // Some hosts deny even shared reads. In that case the worker still has to
    // inspect the live objects and match the session's previously observed tags.
    if File::open(target.path()).is_err_and(|e| matches!(e.raw_os_error(), Some(32 | 33))) {
        return Ok(Vec::new());
    }
    let existing = read_existing(target.path(), target.format(), false)?;
    check_layout(&existing, target)?;
    Ok(existing.shots.iter().map(Shot::tag).collect())
}

fn media_prefix(dir: &str, template: &Template) -> String {
    let mut prefix = "snap_".to_owned();
    let mut suffix = 0;
    loop {
        let path = format!("{dir}/media/{prefix}");
        if !template.keys().any(|name| name.starts_with(&path)) {
            return prefix;
        }
        suffix += 1;
        prefix = format!("snap{suffix}_");
    }
}

pub(crate) struct Package<'a> {
    zip: Option<ZipWriter<&'a mut File>>,
    pub strict: bool,
    verify_legacy: bool,
    parts: BTreeMap<String, u32>,
    archive: Option<Archive>,
    template: Template,
    media_prefix: String,
    overrides: BTreeMap<String, &'static str>,
}

impl Package<'_> {
    pub fn adopted(&self) -> bool {
        !self.template.is_empty()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.template.contains_key(name) || self.parts.contains_key(name)
    }

    pub fn media_name(&self, id: usize) -> String {
        format!("{}{id:04}.png", self.media_prefix)
    }

    pub fn template_xml(&mut self, name: &str) -> Result<Option<String>, SnapError> {
        let Some(base) = self.template.get_mut(name) else {
            return Ok(None);
        };
        if base.is_none() {
            *base = Some(read_xml(self.archive.as_mut().unwrap(), name)?);
        }
        Ok(base.clone())
    }

    pub fn content_type(&mut self, name: &str, kind: &'static str) {
        self.overrides.insert(format!("/{name}"), kind);
    }

    fn write_types(&mut self) -> Result<(), SnapError> {
        let base = self
            .template_xml(CONTENT_TYPES)?
            .unwrap_or_else(|| format!(r#"<Types xmlns="{TYPES}"/>"#));
        let base = declare(base, &[("", TYPES)])?;
        let doc = parse(&base, TYPES, "Types")?;
        let root = doc.root_element();
        let mut additions = String::new();
        for (ext, mime) in [
            (
                "rels",
                "application/vnd.openxmlformats-package.relationships+xml",
            ),
            ("xml", "application/xml"),
            ("png", "image/png"),
            ("json", "application/json"),
        ] {
            if !root.children().any(|n| {
                n.has_tag_name("Default")
                    && n.attribute("Extension")
                        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            }) {
                write!(
                    additions,
                    r#"<Default Extension="{ext}" ContentType="{mime}"/>"#
                )
                .unwrap();
            }
        }
        for (part, kind) in &self.overrides {
            if let Some(existing) = root.children().find(|n| {
                n.has_tag_name("Override") && n.attribute("PartName") == Some(part.as_str())
            }) {
                if existing.attribute("ContentType") != Some(&format!("{MIME}{kind}")) {
                    return Err(error(format!("Conflicting content type for {part}")));
                }
            } else {
                write!(
                    additions,
                    r#"<Override PartName="{}" ContentType="{MIME}{kind}"/>"#,
                    xml(part)
                )
                .unwrap();
            }
        }
        self.xml(CONTENT_TYPES, &insert(root, &additions, &[]))
    }

    pub fn xml(&mut self, name: &str, body: &str) -> Result<(), SnapError> {
        if matches!(self.template.get(name), Some(None)) || self.parts.contains_key(name) {
            return Err(error(format!("Office part collision: {name}")));
        }
        if self.verify_legacy && name.ends_with(".xml") {
            // v1/v2 had no layout signature. Compare the observable geometry
            // of the old shots before accepting the caller's first signature.
            let prior = read_xml(self.archive.as_mut().unwrap(), name)
                .map_err(|_| error("Legacy layout-version mismatch; copy as new"))?;
            if geometry(&prior)? != geometry(body)? {
                return Err(error("Legacy layout-version mismatch; copy as new"));
            }
        }
        self.parts
            .insert(name.to_owned(), crc32fast::hash(body.as_bytes()));
        let Some(zip) = &mut self.zip else {
            return Ok(());
        };
        zip.start_file(
            name,
            FileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(1)),
        )
        .map_err(error)?;
        zip.write_all(body.as_bytes()).map_err(error)
    }

    fn copy_part(&mut self, name: &str) -> Result<(), SnapError> {
        let entry = self
            .archive
            .as_mut()
            .unwrap()
            .by_name(name)
            .map_err(error)?;
        self.parts.insert(name.to_owned(), entry.crc32());
        self.zip
            .as_mut()
            .unwrap()
            .raw_copy_file(entry)
            .map_err(error)
    }

    fn restore_template(&mut self) -> Result<(), SnapError> {
        let untouched: Vec<_> = self
            .template
            .keys()
            .filter(|name| !self.parts.contains_key(*name))
            .cloned()
            .collect();
        for name in untouched {
            if let Some(original) = self.template[&name].clone() {
                self.xml(&name, &original)?;
            } else {
                self.copy_part(&name)?;
            }
        }
        Ok(())
    }

    fn render(
        &mut self,
        target: OfficeTarget<'_>,
        shots: &[Shot],
        current: usize,
    ) -> Result<InsertLocation, SnapError> {
        match target {
            OfficeTarget::Word(rule) => {
                word_ooxml::render(self, rule, shots, current).map(InsertLocation::Word)
            }
            OfficeTarget::Excel(rule) => {
                excel_ooxml::render(self, rule, shots, current).map(InsertLocation::Excel)
            }
        }
    }
}

fn geometry(source: &str) -> Result<Vec<&str>, SnapError> {
    let doc = roxmltree::Document::parse(source).map_err(error)?;
    Ok(doc
        .descendants()
        .filter(|n| {
            matches!(
                n.tag_name().name(),
                "pgSz"
                    | "pgMar"
                    | "gridCol"
                    | "trHeight"
                    | "tcW"
                    | "extent"
                    | "sheet"
                    | "from"
                    | "to"
                    | "c"
            )
        })
        .map(raw)
        .collect())
}

// Keep the read/rebuild/replace transaction serialized for concurrent captures.
pub(crate) static APPEND_LOCK: Mutex<()> = Mutex::new(());

fn backup(archive: Archive, parent: &Path, path: &Path) -> Result<PathBuf, SnapError> {
    let mut source = archive.into_inner();
    source.rewind().map_err(error)?;
    let mut copy = NamedTempFile::new_in(parent).map_err(error)?;
    io::copy(&mut source, &mut copy).map_err(error)?;
    copy.as_file().sync_all().map_err(error)?;
    for suffix in 0..=u32::MAX {
        let mut name = path.as_os_str().to_owned();
        if suffix != 0 {
            name.push(format!(".{suffix}"));
        }
        name.push(".bak");
        match copy.persist_noclobber(&name) {
            Ok(_) => return Ok(name.into()),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => copy = e.file,
            Err(e) => return Err(error(e)),
        }
    }
    Err(error("No free backup name"))
}

pub(crate) fn append(
    target: OfficeTarget<'_>,
    plan: Option<&PlacementPlan<'_>>,
    png: Option<&[u8]>,
    mut shot: Shot,
) -> Result<InsertReceipt, SnapError> {
    if shot.width == 0
        || shot.height == 0
        || png.is_some_and(|p| !p.starts_with(b"\x89PNG\r\n\x1a\n"))
    {
        return Err(error("Expected PNG data and nonzero frame dimensions"));
    }
    let _guard = APPEND_LOCK.lock().map_err(error)?;
    let path = target.path();
    #[cfg(windows)]
    crate::dual_router::check_live_state(path)?;
    let format = target.format();
    let (dir, main, manifest) = format.paths();
    let version = Version::read(path)?;
    let existing = read_existing(path, format, png.is_some())?;
    check_layout(&existing, target)?;
    let verify_legacy = existing.signature.is_none() && !existing.shots.is_empty();
    let Existing {
        mut shots,
        mut archive,
        template,
        ..
    } = existing;
    let replace = archive.is_some();
    let first_continuation = replace && shots.is_empty();
    let prior_count = shots.len();
    let cursor = next(&shots);
    shot.logical_slot = plan.map_or(cursor, |p| p.logical_slot);
    if let Some(plan) = plan {
        shot.op_id.clone_from(&plan.op_id);
    } else if shot.op_id.is_empty() {
        shot.op_id = operation_id(shot.seq, shot.logical_slot);
    }
    if shot.logical_slot == u32::MAX {
        return Err(error("Logical slot exhausted"));
    }
    let prefix = media_prefix(dir, &template);
    let replay = shots.iter().position(|s| s.op_id == shot.op_id);
    let current = if let Some(index) = replay {
        // Compact dispatch carries a retry identity, but never dictates the
        // offline position. Restore the original landing slot on a retry.
        if plan.is_none() {
            shot.logical_slot = shots[index].logical_slot;
        }
        if shots[index] != shot {
            return Err(error(
                "Office operation ID reused with different slot or metadata",
            ));
        }
        if let Some(bytes) = png {
            let name = format!("{dir}/media/{prefix}{:04}.png", index + 1);
            let mut original = Vec::new();
            archive
                .as_mut()
                .unwrap()
                .by_name(&name)
                .map_err(error)?
                .read_to_end(&mut original)
                .map_err(error)?;
            if original != bytes {
                return Err(error("Office operation ID reused with different image"));
            }
        }
        index
    } else {
        if plan.is_some_and(|p| p.expected_version != version) {
            return Err(error("Office target version changed; recheck placement"));
        }
        if shot.logical_slot < cursor {
            return Err(error(format!(
                "Slot {} is occupied or reserved; next slot is {cursor}",
                shot.logical_slot
            )));
        }
        shots.push(shot);
        shots.len() - 1
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = png.filter(|_| replay.is_none());
    let mut temp = if write.is_some() {
        fs::create_dir_all(parent).map_err(error)?;
        Some(NamedTempFile::new_in(parent).map_err(error)?)
    } else {
        None
    };
    let mut pkg = Package {
        zip: None,
        verify_legacy,
        strict: plan.is_some(),
        parts: BTreeMap::new(),
        archive,
        media_prefix: prefix,
        template,
        overrides: BTreeMap::new(),
    };
    if verify_legacy {
        pkg.render(target, &shots[..prior_count], prior_count - 1)?;
        pkg.parts.clear();
        pkg.overrides.clear();
        pkg.verify_legacy = false;
    }
    pkg.zip = temp.as_mut().map(|t| ZipWriter::new(t.as_file_mut()));
    let mut root = Relationships::load(&mut pkg, "")?;
    root.ensure_main(main)?;
    root.add(
        "rId2",
        "https://schemas.snapmatrix.example/relationships/manifest",
        manifest,
    );
    root.write(&mut pkg)?;
    pkg.content_type(main, format.main_type());
    let location = pkg.render(target, &shots, current)?;
    pkg.write_types()?;
    let mut receipt = InsertReceipt {
        op_id: shots[current].op_id.clone(),
        seq: shots[current].seq,
        logical_slot: shots[current].logical_slot,
        location,
        written_image_count: u32::try_from(shots.len()).map_err(error)?,
        next_logical_slot: next(&shots),
        route: OfficeRoute::OfflineOoxml,
        saved_on_disk: true,
        replayed: replay.is_some(),
        backup_path: None,
    };
    let Some(png) = write else { return Ok(receipt) };
    for n in 1..shots.len() {
        pkg.copy_part(&format!("{dir}/media/{}", pkg.media_name(n)))?;
    }
    let media = format!("{dir}/media/{}", pkg.media_name(shots.len()));
    let zip = pkg.zip.as_mut().unwrap();
    zip.start_file(
        &media,
        FileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .map_err(error)?;
    zip.write_all(png).map_err(error)?;
    pkg.parts.insert(media, crc32fast::hash(png));
    pkg.restore_template()?;
    let explicit = shots
        .iter()
        .enumerate()
        .any(|(i, s)| s.logical_slot as usize != i);
    let data = json!({"version":if explicit {3} else {2}, "parts":pkg.parts, "template":pkg.template,
        "layout_signature": target.signature(),
        "shots":shots.iter().map(|s| s.json(explicit)).collect::<Vec<_>>()});
    let mut zip = pkg.zip.take().unwrap();
    zip.start_file(
        manifest,
        FileOptions::default().compression_method(CompressionMethod::Deflated),
    )
    .map_err(error)?;
    serde_json::to_writer(&mut zip, &data).map_err(error)?;
    zip.finish().map_err(error)?.sync_all().map_err(error)?;
    drop(zip);
    let original = pkg.archive.take();
    drop(pkg);
    let temp = temp.unwrap();
    // Reopen the complete package before committing. Reading each entry to EOF
    // verifies the payload against the ZIP directory, not just its recorded CRC.
    {
        let mut reopened = read_existing(temp.path(), format, false)?;
        check_layout(&reopened, target)?;
        if reopened.shots != shots {
            return Err(error(
                "Reopened Office manifest does not match the planned shots",
            ));
        }
        let zip = reopened.archive.as_mut().unwrap();
        for i in 0..zip.len() {
            let mut part = zip.by_index(i).map_err(error)?;
            if part.name().ends_with(".xml") || part.name().ends_with(".rels") {
                let mut text = String::new();
                part.read_to_string(&mut text).map_err(error)?;
                roxmltree::Document::parse(&text).map_err(error)?;
            } else {
                io::copy(&mut part, &mut io::sink()).map_err(error)?;
            }
        }
    }
    if first_continuation {
        receipt.backup_path = Some(backup(original.unwrap(), parent, path)?);
    } else {
        drop(original);
    }
    if replace {
        if Version::read(path)? != version {
            return Err(error("Office target changed before replacement"));
        }
        temp.persist(path).map_err(error)?;
    } else {
        temp.persist_noclobber(path).map_err(error)?;
    }
    Ok(receipt)
}
