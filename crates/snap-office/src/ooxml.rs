//! Work on source ranges, so unmodified template markup (including unknown
//! extensions, namespace declarations, and formatting) survives byte for byte.
use std::collections::BTreeMap;
use std::fmt::Write;

use roxmltree::{Document, Node};
use snap_types::SnapError;

use crate::package::{error, xml, Package, REL};

pub(crate) const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(crate) const SHEET: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub(crate) const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

pub(crate) fn parse<'a>(source: &'a str, ns: &str, tag: &str) -> Result<Document<'a>, SnapError> {
    let doc = Document::parse(source).map_err(error)?;
    if !doc.root_element().has_tag_name((ns, tag)) {
        return Err(error(format!("Expected OOXML {tag} root")));
    }
    Ok(doc)
}

pub(crate) fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Result<Node<'a, 'i>, SnapError> {
    node.children()
        .find(|n| n.has_tag_name(name) && n.tag_name().namespace() == node.tag_name().namespace())
        .ok_or_else(|| error(format!("Missing OOXML {name}")))
}

pub(crate) fn raw<'i>(node: Node<'_, 'i>) -> &'i str {
    &node.document().input_text()[node.range()]
}

fn qname(element: &str) -> &str {
    element[1..]
        .split([' ', '\t', '\n', '\r', '/', '>'])
        .next()
        .unwrap()
}

/// Declare prefixes used by inserted fragments without replacing the root.
pub(crate) fn declare(mut source: String, bindings: &[(&str, &str)]) -> Result<String, SnapError> {
    let doc = Document::parse(&source).map_err(error)?;
    let root = doc.root_element();
    let mut extra = String::new();
    for &(prefix, ns) in bindings {
        let prefix = (!prefix.is_empty()).then_some(prefix);
        match root.lookup_namespace_uri(prefix) {
            Some(uri) if uri != ns => return Err(error("Conflicting template namespace")),
            Some(_) => (),
            None => match prefix {
                Some(p) => write!(extra, r#" xmlns:{p}="{ns}""#).unwrap(),
                None => write!(extra, r#" xmlns="{ns}""#).unwrap(),
            },
        }
    }
    let pos = root.range().start + 1 + qname(raw(root)).len();
    source.insert_str(pos, &extra);
    Ok(source)
}

/// Return just this element, retaining all attributes and expanding <tag/> if needed.
pub(crate) fn with_children(node: Node<'_, '_>, content: &str) -> String {
    let text = raw(node);
    if let Some(open) = text.strip_suffix("/>") {
        return format!("{open}>{content}</{}>", qname(text));
    }
    let end = text.rfind("</").unwrap();
    let start = node
        .first_child()
        .map_or(end, |n| n.range().start - node.range().start);
    format!("{}{content}{}", &text[..start], &text[end..])
}

/// Return the entire XML part with new children before a schema-specific tail.
pub(crate) fn insert(node: Node<'_, '_>, content: &str, before: &[&str]) -> String {
    let mut source = node.document().input_text().to_owned();
    if content.is_empty() {
        return source;
    }
    if let Some(next) = node.children().find(|n| {
        n.is_element()
            && n.tag_name().namespace() == node.tag_name().namespace()
            && before.contains(&n.tag_name().name())
    }) {
        source.insert_str(next.range().start, content);
    } else if let Some(end) = raw(node).rfind("</").filter(|_| !raw(node).ends_with("/>")) {
        source.insert_str(node.range().start + end, content);
    } else {
        source.replace_range(node.range(), &with_children(node, content));
    }
    source
}

pub(crate) fn rels_path(source: &str) -> String {
    match source.rsplit_once('/') {
        Some((dir, part)) => format!("{dir}/_rels/{part}.rels"),
        None => format!("_rels/{source}.rels"),
    }
}

/// Only resolve local OPC targets inside the archive. External links remain
/// untouched in the original XML and cannot become writable parts.
fn resolve(source: &str, target: &str) -> Result<String, SnapError> {
    let mut path = Vec::new();
    if !target.starts_with('/') {
        if let Some((dir, _)) = source.rsplit_once('/') {
            path.extend(dir.split('/'));
        }
    }
    for item in target.split('/') {
        match item {
            "" | "." => (),
            ".." => {
                path.pop()
                    .ok_or_else(|| error("Invalid relationship path"))?;
            }
            s if s.contains([':', '\\']) => return Err(error("Expected local relationship")),
            s => path.push(s),
        }
    }
    Ok(path.join("/"))
}

pub(crate) struct Relationships {
    source: String,
    base: String,
    links: BTreeMap<String, (String, String)>,
    additions: String,
}

impl Relationships {
    pub fn load(pkg: &mut Package<'_>, source: &str) -> Result<Self, SnapError> {
        let base = pkg
            .template_xml(&rels_path(source))?
            .unwrap_or_else(|| format!(r#"<Relationships xmlns="{RELS}"/>"#));
        let base = declare(base, &[("", RELS)])?;
        let doc = parse(&base, RELS, "Relationships")?;
        let mut links = BTreeMap::new();
        for link in doc
            .root_element()
            .children()
            .filter(|n| n.has_tag_name((RELS, "Relationship")))
        {
            let id = link.attribute("Id").unwrap_or_default();
            let kind = link.attribute("Type").unwrap_or_default();
            let target = link.attribute("Target").unwrap_or_default();
            if id.is_empty() || target.is_empty() || kind.is_empty() || links.contains_key(id) {
                return Err(error("Invalid or duplicate template relationship"));
            }
            let target = if link.attribute("TargetMode") == Some("External") {
                ""
            } else {
                target
            };
            links.insert(id.to_owned(), (kind.to_owned(), target.to_owned()));
        }
        Ok(Self {
            source: source.to_owned(),
            base,
            links,
            additions: String::new(),
        })
    }

    pub fn target(&self, id: &str, kind: &str) -> Result<String, SnapError> {
        let (_, target) = self
            .links
            .get(id)
            .filter(|(ty, path)| ty == &format!("{REL}/{kind}") && !path.is_empty())
            .ok_or_else(|| error(format!("Missing internal {kind} relationship {id}")))?;
        resolve(&self.source, target)
    }

    pub fn ensure_main(&mut self, main: &str) -> Result<(), SnapError> {
        let ty = format!("{REL}/officeDocument");
        if let Some((id, _)) = self.links.iter().find(|(_, (kind, _))| kind == &ty) {
            if self.target(id, "officeDocument")? != main {
                return Err(error("Unrelated Office document"));
            }
        } else {
            self.add("rId1", &ty, main);
        }
        Ok(())
    }

    pub fn add(&mut self, preferred: &str, kind: &str, target: &str) -> String {
        let mut id = preferred.to_owned();
        let mut suffix = 0;
        while self.links.contains_key(&id) {
            suffix += 1;
            id = format!("{preferred}_{suffix}");
        }
        write!(
            self.additions,
            r#"<Relationship Id="{id}" Type="{kind}" Target="{}"/>"#,
            xml(target)
        )
        .unwrap();
        self.links
            .insert(id.clone(), (kind.to_owned(), target.to_owned()));
        id
    }

    pub fn write(self, pkg: &mut Package<'_>) -> Result<(), SnapError> {
        let doc = parse(&self.base, RELS, "Relationships")?;
        let part = insert(doc.root_element(), &self.additions, &[]);
        pkg.xml(&rels_path(&self.source), &part)
    }
}
