use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::Path;
use std::sync::Mutex;

use serde_json::{json, Value};
use snap_types::{CapturedFrameMeta, SnapError};
use tempfile::NamedTempFile;
use zip::{write::FileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::naming_sink::expand_tokens;

pub(crate) const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(crate) const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(crate) const TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="json" ContentType="application/json"/>"#;
pub(crate) const RELS: &str =
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#;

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

// Only layout metadata lives in the manifest. Media IDs are one-based insertion
// ordinals, independent of file sequence gaps, resets or duplicate numbers.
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

pub(crate) struct Package<'a> {
    zip: ZipWriter<&'a mut File>,
    parts: BTreeMap<String, u32>,
}

impl Package<'_> {
    pub fn xml(&mut self, name: &str, body: &str) -> Result<(), SnapError> {
        // A manual edit can leave all package names unchanged. Compare the
        // ZIP directory's XML CRCs on reopen before replacing authored content.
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
}

type Archive = ZipArchive<BufReader<File>>;

fn read_existing(
    path: &Path,
    format: Format,
    for_append: bool,
) -> Result<(Vec<Shot>, Option<Archive>), SnapError> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    if for_append {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((vec![], None)),
        Err(e) => return Err(error(e)),
    };
    #[cfg(not(windows))]
    if for_append {
        file.try_lock().map_err(error)?;
    }
    let (dir, main, manifest) = format.paths();
    let mut zip = ZipArchive::new(BufReader::new(file)).map_err(error)?;
    let data: Value = serde_json::from_reader(
        zip.by_name(manifest)
            .map_err(|_| error("Missing SnapMatrix manifest; refusing to replace document"))?,
    )
    .map_err(error)?;
    let shots = data["shots"]
        .as_array()
        .ok_or_else(|| error("Invalid shots list"))?;
    let parts = data["parts"]
        .as_object()
        .ok_or_else(|| error("Invalid parts list"))?;
    let media = format!("{dir}/media/");
    if data["version"] != 1
        || shots.is_empty()
        || shots.iter().any(|s| !s.is_object())
        || !zip.file_names().any(|n| n == main)
        || zip.file_names().filter(|n| n.starts_with(&media)).count() != shots.len()
        || parts.len() + shots.len() + 1 != zip.len()
        || !parts.contains_key(main)
        || parts
            .iter()
            .any(|(name, crc)| !zip.by_name(name).is_ok_and(|entry| *crc == entry.crc32()))
    {
        return Err(error(
            "Document changed outside SnapMatrix or has an invalid manifest",
        ));
    }
    let shots = shots
        .iter()
        .cloned()
        .map(Shot::from_json)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((shots, Some(zip)))
}

pub(crate) fn progress(path: &Path, format: Format) -> Result<(u32, u32), SnapError> {
    let (shots, _) = read_existing(path, format, false)?;
    let highest = shots.iter().map(|s| s.seq).max().unwrap_or(0);
    Ok((u32::try_from(shots.len()).map_err(error)?, highest))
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
    let (mut shots, mut existing) = read_existing(path, format, true)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(error)?;
    let mut temp = NamedTempFile::new_in(parent).map_err(error)?;
    let mut pkg = Package {
        zip: ZipWriter::new(temp.as_file_mut()),
        parts: BTreeMap::new(),
    };
    if let Some(zip) = &mut existing {
        for n in 1..=shots.len() {
            let entry = zip
                .by_name(&format!("{dir}/media/snap_{n:04}.png"))
                .map_err(error)?;
            pkg.zip.raw_copy_file(entry).map_err(error)?;
        }
    }
    shots.push(shot);
    pkg.zip
        .start_file(
            format!("{dir}/media/snap_{:04}.png", shots.len()),
            FileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .map_err(error)?;
    pkg.zip.write_all(png).map_err(error)?;
    // Desktop Office requires a URL-shaped relationship type, even for a local part.
    pkg.xml("_rels/.rels", &format!(r#"{RELS}<Relationship Id="rId1" Type="{REL}/officeDocument" Target="{main}"/><Relationship Id="rId2" Type="https://schemas.snapmatrix.example/relationships/manifest" Target="{manifest}"/></Relationships>"#))?;
    let result = render(&mut pkg, &shots)?;
    let data = json!({"version":1, "parts":pkg.parts,
        "shots":shots.iter().map(Shot::json).collect::<Vec<_>>()});
    pkg.zip
        .start_file(manifest, FileOptions::default())
        .map_err(error)?;
    serde_json::to_writer(&mut pkg.zip, &data).map_err(error)?;
    pkg.zip.finish().map_err(error)?;
    drop(pkg);
    if existing.is_some() {
        // On Windows the original must be closed before MoveFileEx can replace it.
        drop(existing);
        temp.persist(path).map_err(error)?;
    } else {
        temp.persist_noclobber(path).map_err(error)?;
    }
    Ok(result)
}
