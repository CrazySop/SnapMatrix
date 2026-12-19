use std::collections::BTreeMap;
use std::fmt::{Display, Write as _};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::sync::Mutex;

use serde_json::{json, Value};
use snap_types::{CapturedFrameMeta, SnapError};
use tempfile::NamedTempFile;
use zip::{write::FileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::naming_sink::expand_tokens;
use crate::ooxml::{child, declare, insert, parse, Relationships, SHEET, TYPES, WORD};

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
pub(crate) struct Shot {
    pub seq: u32,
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
            width: meta.width_px,
            height: meta.height_px,
            title: meta.window_title.clone(),
            date: meta.date_ymd.clone(),
            time: meta.timestamp_hms.clone(),
        }
    }

    fn from_json(mut value: Value) -> Result<Self, SnapError> {
        Ok(Self {
            seq: serde_json::from_value(value["seq"].take()).map_err(error)?,
            width: serde_json::from_value(value["width"].take()).map_err(error)?,
            height: serde_json::from_value(value["height"].take()).map_err(error)?,
            title: serde_json::from_value(value["title"].take()).map_err(error)?,
            date: serde_json::from_value(value["date"].take()).map_err(error)?,
            time: serde_json::from_value(value["time"].take()).map_err(error)?,
        })
    }

    fn json(&self) -> Value {
        json!({"seq":self.seq, "width":self.width, "height":self.height,
               "title":self.title, "date":self.date, "time":self.time})
    }

    pub fn expand(&self, template: &str) -> String {
        expand_tokens(template, |key| {
            Some(match key {
                "seq" => self.seq.to_string(),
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
// their original XML saved. Reflowing with a different rule starts from the
// same template, even if a previously used worksheet is no longer a target.
type Template = BTreeMap<String, Option<String>>;

#[derive(Default)]
struct Existing {
    archive: Option<Archive>,
    template: Template,
    shots: Vec<Shot>,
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
    Ok(())
}

fn read_existing(path: &Path, format: Format, for_append: bool) -> Result<Existing, SnapError> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    if for_append {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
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
        });
    }

    let mut data: Value =
        serde_json::from_reader(zip.by_name(manifest).map_err(error)?).map_err(error)?;
    let template: Template = match data["version"].as_u64() {
        Some(1) => BTreeMap::new(),
        Some(2) => serde_json::from_value(data["template"].take()).map_err(error)?,
        _ => return Err(error("Invalid SnapMatrix manifest version")),
    };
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
        .map(Shot::from_json)
        .collect::<Result<_, _>>()?;
    Ok(Existing {
        shots,
        archive: Some(zip),
        template,
    })
}

pub(crate) fn progress(path: &Path, format: Format) -> Result<(u32, u32), SnapError> {
    let shots = read_existing(path, format, false)?.shots;
    let highest = shots.iter().map(|s| s.seq).max().unwrap_or(0);
    Ok((u32::try_from(shots.len()).map_err(error)?, highest))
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
    zip: ZipWriter<&'a mut File>,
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
        self.parts
            .insert(name.to_owned(), crc32fast::hash(body.as_bytes()));
        self.zip
            .start_file(
                name,
                FileOptions::default()
                    .compression_method(CompressionMethod::Deflated)
                    .compression_level(Some(1)),
            )
            .map_err(error)?;
        self.zip.write_all(body.as_bytes()).map_err(error)
    }

    fn copy_part(&mut self, name: &str) -> Result<(), SnapError> {
        let entry = self
            .archive
            .as_mut()
            .unwrap()
            .by_name(name)
            .map_err(error)?;
        self.parts.insert(name.to_owned(), entry.crc32());
        self.zip.raw_copy_file(entry).map_err(error)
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
}

// Keep the read/rebuild/replace transaction serialized for concurrent captures.
static APPEND_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn append<T>(
    path: &Path,
    format: Format,
    png: &[u8],
    shot: Shot,
    render: impl FnOnce(&mut Package<'_>, &[Shot]) -> Result<T, SnapError>,
) -> Result<T, SnapError> {
    if shot.width == 0 || shot.height == 0 || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(error("Expected PNG data and nonzero frame dimensions"));
    }
    let _guard = APPEND_LOCK.lock().map_err(error)?;
    let (dir, main, manifest) = format.paths();
    let Existing {
        mut shots,
        archive,
        template,
    } = read_existing(path, format, true)?;
    let replace = archive.is_some();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(error)?;
    let mut temp = NamedTempFile::new_in(parent).map_err(error)?;
    let mut pkg = Package {
        zip: ZipWriter::new(temp.as_file_mut()),
        parts: BTreeMap::new(),
        archive,
        media_prefix: media_prefix(dir, &template),
        template,
        overrides: BTreeMap::new(),
    };
    for n in 1..=shots.len() {
        pkg.copy_part(&format!("{dir}/media/{}", pkg.media_name(n)))?;
    }
    shots.push(shot);
    let media = format!("{dir}/media/{}", pkg.media_name(shots.len()));
    pkg.zip
        .start_file(
            &media,
            FileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .map_err(error)?;
    pkg.zip.write_all(png).map_err(error)?;
    pkg.parts.insert(media, crc32fast::hash(png));

    let mut root = Relationships::load(&mut pkg, "")?;
    root.ensure_main(main)?;
    root.add(
        "rId2",
        "https://schemas.snapmatrix.example/relationships/manifest",
        manifest,
    );
    root.write(&mut pkg)?;
    pkg.content_type(main, format.main_type());
    let result = render(&mut pkg, &shots)?;
    pkg.write_types()?;
    pkg.restore_template()?;
    let data = json!({"version":2, "parts":pkg.parts, "template":pkg.template,
        "shots":shots.iter().map(Shot::json).collect::<Vec<_>>()});
    pkg.zip
        .start_file(
            manifest,
            FileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .map_err(error)?;
    serde_json::to_writer(&mut pkg.zip, &data).map_err(error)?;
    pkg.zip.finish().map_err(error)?;
    // Release the original file's exclusive handle before atomic replacement.
    drop(pkg);
    if replace {
        temp.persist(path).map_err(error)?;
    } else {
        temp.persist_noclobber(path).map_err(error)?;
    }
    Ok(result)
}
