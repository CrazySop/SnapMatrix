//! Read package parts in memory. Relationship IDs are scoped to their source part.
use std::collections::HashMap;
use std::io::{Cursor, Read};

use roxmltree::{Document, Node};
use zip::ZipArchive;

use super::{AuditFailure, AuditResult, R};

const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const MAX_PART_BYTES: u64 = 128 * 1024 * 1024;

pub(super) type Package<'a> = ZipArchive<Cursor<&'a [u8]>>;

pub(super) fn open(bytes: &[u8]) -> AuditResult<Package<'_>> {
    let zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| AuditFailure::new("ZIP", e))?;
    if zip.file_names().count() != zip.len() {
        return Err(AuditFailure::new("ZIP", "duplicate part name"));
    }
    Ok(zip)
}

fn read_part(zip: &mut Package<'_>, part: &str) -> AuditResult<Vec<u8>> {
    let file = zip.by_name(part).map_err(|e| AuditFailure::new(part, e))?;
    let mut bytes = Vec::new();
    file.take(MAX_PART_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| AuditFailure::new(part, e))?;
    if bytes.len() as u64 > MAX_PART_BYTES {
        return Err(AuditFailure::new(part, "part exceeds 128 MiB audit limit"));
    }
    Ok(bytes)
}

pub(super) fn xml(zip: &mut Package<'_>, part: &str) -> AuditResult<String> {
    String::from_utf8(read_part(zip, part)?).map_err(|e| AuditFailure::new(part, e))
}

pub(super) fn parse<'a>(
    part: &str,
    text: &'a str,
    root: (&str, &str),
) -> AuditResult<Document<'a>> {
    let doc = Document::parse(text).map_err(|e| AuditFailure::new(part, e))?;
    if !doc.root_element().has_tag_name(root) {
        return Err(AuditFailure::new(part, format!("expected {} root", root.1)));
    }
    Ok(doc)
}

pub(super) fn check_manifest(zip: &mut Package<'_>) -> AuditResult<()> {
    let types = "[Content_Types].xml";
    let ns = "http://schemas.openxmlformats.org/package/2006/content-types";
    parse(types, &xml(zip, types)?, (ns, "Types"))?;
    let rels = "_rels/.rels";
    parse(rels, &xml(zip, rels)?, (REL, "Relationships"))?;
    Ok(())
}

pub(super) struct Relationships {
    part: String,
    targets: HashMap<String, (String, String)>,
}

impl Relationships {
    pub(super) fn load(zip: &mut Package<'_>, source: &str) -> AuditResult<Self> {
        let (dir, file) = source
            .rsplit_once('/')
            .ok_or_else(|| AuditFailure::new(source, "invalid source part"))?;
        let part = format!("{dir}/_rels/{file}.rels");
        let text = xml(zip, &part)?;
        let doc = parse(&part, &text, (REL, "Relationships"))?;
        let mut targets = HashMap::new();
        for rel in doc.root_element().children().filter(Node::is_element) {
            let id = rel.attribute("Id").unwrap_or_default();
            let kind = rel.attribute("Type").unwrap_or_default();
            let target = rel.attribute("Target").unwrap_or_default();
            if !rel.has_tag_name((REL, "Relationship"))
                || id.is_empty()
                || kind.is_empty()
                || target.is_empty()
            {
                return Err(AuditFailure::new(&part, "invalid relationship"));
            }
            // Keep external links in the ID set, but never follow them.
            let path = match rel.attribute("TargetMode") {
                Some("External") => String::new(),
                None | Some("Internal") => resolve_path(dir, target)
                    .ok_or_else(|| AuditFailure::new(&part, format!("invalid target {target}")))?,
                _ => return Err(AuditFailure::new(&part, "invalid TargetMode")),
            };
            if targets
                .insert(id.to_owned(), (kind.to_owned(), path))
                .is_some()
            {
                return Err(AuditFailure::new(
                    &part,
                    format!("duplicate relationship {id}"),
                ));
            }
        }
        Ok(Self { part, targets })
    }

    pub(super) fn target(&self, node: Node<'_, '_>, kind: &str) -> AuditResult<&str> {
        let attr = if kind == "image" { "embed" } else { "id" };
        let id = node
            .attribute((R, attr))
            .ok_or_else(|| AuditFailure::new(&self.part, format!("missing r:{attr}")))?;
        match self.targets.get(id) {
            Some((ty, path)) if ty == &format!("{R}/{kind}") && !path.is_empty() => Ok(path),
            _ => Err(AuditFailure::new(
                &self.part,
                format!("unresolved internal {kind} relationship {id}"),
            )),
        }
    }
}

// OPC targets use forward slashes and are relative to the source, not its .rels file.
fn resolve_path<'a>(dir: &'a str, target: &'a str) -> Option<String> {
    if target.contains(['\\', ':', '?', '#']) {
        return None;
    }
    let mut segments = Vec::new();
    let relative = if let Some(absolute) = target.strip_prefix('/') {
        absolute
    } else {
        segments.extend(dir.split('/'));
        target
    };
    for segment in relative.split('/') {
        match segment {
            "" => return None,
            "." => continue,
            ".." => {
                segments.pop()?;
            }
            _ => segments.push(segment),
        }
    }
    Some(segments.join("/"))
}

pub(super) fn png_size(
    zip: &mut Package<'_>,
    path: &str,
    media_dir: &str,
) -> AuditResult<(u32, u32)> {
    if !path.starts_with(media_dir) || !path.to_ascii_lowercase().ends_with(".png") {
        return Err(AuditFailure::new(
            path,
            format!("expected PNG under {media_dir}"),
        ));
    }
    let bytes = read_part(zip, path)?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(AuditFailure::new(path, "invalid PNG signature"));
    }
    // Read IHDR and check the chunk stream through IEND without allocating a pixel buffer.
    let mut reader = png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .map_err(|e| AuditFailure::new(path, e))?;
    reader.finish().map_err(|e| AuditFailure::new(path, e))?;
    Ok((reader.info().width, reader.info().height))
}
