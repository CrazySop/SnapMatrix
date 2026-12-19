use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use regex_lite::Regex;
use snap_types::{
    CaptureMode, CapturedFrameMeta, ConflictPolicy, CursorSnapshot, FileNamingRule, OutputProfile,
    SnapError,
};
use tempfile::NamedTempFile;

use crate::excel_ooxml::{checked_slot, sheet_name};
use crate::package::{progress, Format};

// Single pass: a title containing "{seq}" must never act as a second template.
pub(crate) fn expand_tokens(
    pattern: &str,
    mut value: impl FnMut(&str) -> Option<String>,
) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some((before, tail)) = rest.split_once('{') {
        let Some((key, after)) = tail.split_once('}') else {
            break;
        };
        out.push_str(before);
        if let Some(replacement) = value(key) {
            out.push_str(&replacement);
        } else {
            out.push('{');
            out.push_str(key);
            out.push('}');
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn seq_width(key: &str, rule: &FileNamingRule) -> Option<usize> {
    let width = if key == "seq" {
        rule.seq_padding
    } else {
        key.strip_prefix("seq:0")?
            .strip_suffix('d')?
            .parse::<u8>()
            .ok()?
    };
    Some(usize::from(width.max(1)))
}

fn win_limit(key: &str) -> Option<usize> {
    if key == "win" {
        Some(usize::MAX)
    } else {
        key.strip_prefix("win:")?.parse().ok()
    }
}

fn digits(s: &str, n: usize) -> String {
    s.chars().filter(char::is_ascii_digit).take(n).collect()
}

fn clean(s: &str) -> String {
    clean_literal(s.trim_end_matches(['.', ' ']))
}

fn guard_name(mut name: String) -> String {
    if name.is_empty() {
        return "Capture".into();
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
    {
        name.insert(0, '_');
    }
    name
}

pub fn expand_filename(
    rule: &FileNamingRule,
    meta: &CapturedFrameMeta,
    mode: CaptureMode,
    seq: u32,
) -> String {
    let name = expand_tokens(&rule.pattern, |key| {
        if let Some(width) = seq_width(key, rule) {
            return Some(format!("{seq:0width$}"));
        }
        if let Some(n) = win_limit(key) {
            return Some(FileNamingRule::sanitize_token(&meta.window_title, n));
        }
        Some(match key {
            "proj" => FileNamingRule::sanitize_token(&rule.project_prefix, usize::MAX),
            "date" | "date:YYYYMMDD" => digits(&meta.date_ymd, 8),
            "time" | "time:HHmmss" => digits(&meta.timestamp_hms, 6),
            "WxH" => format!("{}x{}", meta.width_px, meta.height_px),
            "mode" => match mode {
                CaptureMode::RegionInteractive => "RegionInteractive",
                CaptureMode::RepeatLastRegion => "RepeatLastRegion",
                CaptureMode::ActiveWindowShadowless => "ActiveWindowShadowless",
                CaptureMode::WindowOrControlPicker => "WindowOrControlPicker",
                CaptureMode::FullScreen(_) => "FullScreen",
            }
            .to_owned(),
            _ => return None,
        })
    });
    guard_name(clean(&name))
}

fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\')
        }
        out.push(c);
    }
    out
}

// Compile only the configured literals/project and sequence position. Unrelated
// numbers (dates, dimensions, titles, other projects) do not advance the cursor.
fn sequence_pattern(rule: &FileNamingRule) -> Option<Regex> {
    let mut has_seq = false;
    let mut pattern = String::new();
    let mut rest = rule.pattern.trim_end_matches(['.', ' ']);
    while let Some((before, tail)) = rest.split_once('{') {
        let Some((key, after)) = tail.split_once('}') else {
            break;
        };
        pattern.push_str(&escape(&clean_literal(before)));
        if let Some(width) = seq_width(key, rule) {
            let field = format!("[0-9]{{{width},}}");
            if !has_seq {
                pattern.push_str(&format!("({field})"));
            } else {
                pattern.push_str(&field);
            }
            has_seq = true;
        } else {
            pattern.push_str(&match key {
                "proj" => escape(&FileNamingRule::sanitize_token(
                    &rule.project_prefix,
                    usize::MAX,
                )),
                "date" | "date:YYYYMMDD" => "[0-9]{8}".into(),
                "time" | "time:HHmmss" => "[0-9]{6}".into(),
                "WxH" => "[0-9]+x[0-9]+".into(),
                "mode" => "[A-Za-z]+".into(),
                _ if win_limit(key).is_some() => ".+?".into(),
                _ => escape(&clean_literal(&format!("{{{key}}}"))),
            });
        }
        rest = after;
    }
    pattern.push_str(&escape(&clean(rest)));
    if !has_seq && rule.conflict != ConflictPolicy::AutoIncrement {
        return None;
    }
    let at = pattern.rfind(r"\.").unwrap_or(pattern.len());
    if !has_seq {
        pattern.insert_str(at, "(?:_([0-9]+))?");
    } else if rule.conflict == ConflictPolicy::TimestampSuffix {
        pattern.insert_str(at, "(?:_[0-9]+_[0-9]+(?:_[0-9]+)?)?");
    }
    Regex::new(&format!("(?i)^_?{pattern}$")).ok()
}

fn clean_literal(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

fn directory(rule: &FileNamingRule) -> &Path {
    if rule.target_dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        &rule.target_dir
    }
}

pub fn discover_next_sequence(rule: &FileNamingRule) -> u32 {
    let Some(pattern) = sequence_pattern(rule) else {
        return rule.seq_start;
    };
    let Ok(files) = fs::read_dir(directory(rule)) else {
        return rule.seq_start;
    };
    files
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name();
            let matched = pattern.captures(name.to_str()?)?;
            match matched.get(1) {
                Some(seq) => seq.as_str().parse::<u32>().ok(),
                None => Some(rule.seq_start),
            }
        })
        .fold(rule.seq_start, |next, seq| next.max(seq.saturating_add(1)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileWriteReport {
    pub path: PathBuf,
    pub seq: u32,
}

fn suffix(name: &str, tail: &str) -> String {
    let pos = name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len());
    format!("{}_{tail}{}", &name[..pos], &name[pos..])
}

fn io_error(e: impl std::fmt::Display) -> SnapError {
    SnapError::IoError(e.to_string())
}

/// Stage once beside the destination and atomically publish. In a race the losing
/// writer reuses the same complete temporary file for its next candidate.
pub fn write_capture(
    rule: &FileNamingRule,
    png: &[u8],
    meta: &CapturedFrameMeta,
    mode: CaptureMode,
    mut seq: u32,
) -> Result<FileWriteReport, SnapError> {
    let dir = directory(rule);
    fs::create_dir_all(dir).map_err(io_error)?;
    let mut temp = NamedTempFile::new_in(dir).map_err(io_error)?;
    temp.write_all(png).map_err(io_error)?;
    let first = expand_filename(rule, meta, mode, seq);
    let mut name = first.clone();
    let mut tries = 0u32;
    loop {
        let path = dir.join(&name);
        if rule.conflict == ConflictPolicy::OverwriteTarget {
            temp.persist(&path).map_err(io_error)?;
            return Ok(FileWriteReport { path, seq });
        }
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(FileWriteReport { path, seq }),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(io_error(e)),
        }
        tries = tries
            .checked_add(1)
            .ok_or_else(|| io_error("Suffix exhausted"))?;
        if rule.conflict == ConflictPolicy::AutoIncrement {
            // A constant template has no sequence field. On restart the
            // caller already supplied the next available suffix.
            if tries == 1
                && seq > rule.seq_start
                && first == expand_filename(rule, meta, mode, rule.seq_start)
            {
                name = suffix(&first, &rule.format_seq(seq));
                continue;
            }
            seq = seq
                .checked_add(1)
                .ok_or_else(|| io_error("Sequence exhausted"))?;
            name = expand_filename(rule, meta, mode, seq);
            if name == first {
                name = suffix(&first, &rule.format_seq(seq));
            }
        } else {
            let mut stamp = format!(
                "{}_{}",
                digits(&meta.date_ymd, 8),
                digits(&meta.timestamp_hms, 6)
            );
            if tries > 1 {
                stamp.push_str(&format!("_{tries}"));
            }
            name = suffix(&first, &stamp);
        }
    }
}

/// Counts are independent of the file sequence, including for live Office sessions.
pub fn cursor_snapshot(
    profile: &OutputProfile,
    next_seq: u32,
    word_count: u32,
    excel_count: u32,
) -> Result<CursorSnapshot, SnapError> {
    let mut cursor = CursorSnapshot {
        next_seq,
        word_page_1based: 0,
        word_slot_in_page_1based: 0,
        word_slots_per_page: 0,
        excel_sheet_name: String::new(),
        excel_cell_a1: String::new(),
        excel_slot_in_sheet_1based: 0,
        excel_max_per_sheet: 0,
    };
    if let Some(word) = &profile.word_sink {
        let n = word.slots_per_page();
        cursor.word_slots_per_page = n;
        cursor.word_page_1based = (word_count / n).saturating_add(1);
        cursor.word_slot_in_page_1based = word_count % n + 1;
    }
    if let Some(excel) = &profile.excel_sink {
        let (sheet, cell) = checked_slot(excel, excel_count)?;
        let k = excel.max_images_per_sheet.max(1);
        cursor.excel_sheet_name = sheet_name(excel, sheet + 1);
        cursor.excel_cell_a1 = cell.to_a1();
        cursor.excel_max_per_sheet = k;
        cursor.excel_slot_in_sheet_1based = excel_count % k + 1;
    }
    Ok(cursor)
}

/// Restore the next offline targets after a restart.
pub fn discover_cursor(profile: &OutputProfile) -> Result<CursorSnapshot, SnapError> {
    let (word, word_seq) = profile
        .word_sink
        .as_ref()
        .map(|r| progress(&r.docx_path, Format::Word))
        .transpose()?
        .unwrap_or_default();
    let (excel, excel_seq) = profile
        .excel_sink
        .as_ref()
        .map(|r| progress(&r.xlsx_path, Format::Excel))
        .transpose()?
        .unwrap_or_default();
    let next = profile
        .file_sink
        .as_ref()
        .map(discover_next_sequence)
        .unwrap_or_else(|| word_seq.max(excel_seq).saturating_add(1));
    cursor_snapshot(profile, next, word, excel)
}
