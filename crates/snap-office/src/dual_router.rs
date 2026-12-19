//! Probe without opening the document for truncation. Live COM attaches only to
//! the requested file. It never saves, closes, or quits a user's Office session.
use std::fs::OpenOptions;
use std::path::Path;

use serde_json::{json, Value};
use snap_types::{
    AnchorMode, CapturedFrameMeta, ExcelLayoutRule, OfficeRoutePolicy, SnapError, WordLayoutRule,
};

use crate::excel_ooxml::{checked_slot, companions, sheet_name};
use crate::package::{error, Shot};
use crate::word_ooxml::Grid;
use crate::{append_image_to_docx, append_image_to_xlsx, ExcelInsertReport, WordInsertReport};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeRoute {
    OfflineOoxml,
    LiveCom,
}

#[derive(Clone, Copy, Debug)]
pub enum OfficeTarget<'a> {
    Word(&'a WordLayoutRule),
    Excel(&'a ExcelLayoutRule),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfficeInsertReport {
    Word(WordInsertReport),
    Excel(ExcelInsertReport),
    /// Inserted into the live document. Changes are still unsaved.
    LiveCom,
}

pub fn is_file_locked(path: &Path) -> bool {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    match options.open(path) {
        #[cfg(windows)]
        Err(e) => matches!(e.raw_os_error(), Some(32 | 33)),
        #[cfg(not(windows))]
        Ok(file) => file.try_lock().is_err(),
        _ => false,
    }
}

pub fn select_route(policy: OfficeRoutePolicy, locked: bool) -> OfficeRoute {
    match policy {
        OfficeRoutePolicy::LiveComOnly => OfficeRoute::LiveCom,
        OfficeRoutePolicy::AutoDualProbeRot if locked => OfficeRoute::LiveCom,
        _ => OfficeRoute::OfflineOoxml,
    }
}

// Compact JSON has no literal line breaks. No title, path, or cell value can
// terminate this single-quoted here-string or be evaluated as PowerShell.
fn script(data: Value, commands: &str) -> String {
    format!("$ErrorActionPreference = 'Stop'\n$d = ConvertFrom-Json -InputObject @'\n{data}\n'@\n{commands}")
}

const WORD: &str = r#"
$app = $null
foreach ($progId in @('Word.Application', 'Kwps.Application', 'Wps.Application')) {
    try {
        $app = [Runtime.InteropServices.Marshal]::GetActiveObject($progId)
        if ($app) { break }
    } catch {}
}
if (-not $app) { throw 'No active Microsoft Word or WPS Writer instance found' }
$doc = $null
foreach ($candidate in $app.Documents) {
    if ($candidate.FullName -ieq [IO.Path]::GetFullPath($d.path)) { $doc = $candidate; break }
}
if (!$doc -or $doc.ReadOnly) { throw 'Target Word document is not open for editing' }
$table = $null
$mark = $d.table.Replace(' ', '_')
if ($doc.Bookmarks.Exists($mark)) {
    $table = $doc.Bookmarks.Item($mark).Range.Tables.Item(1)
} else {
    foreach ($part in $doc.Tables) {
        if ($part.Title -eq $d.table) { $table = $part; break }
    }
}
$undo = $null
$undoStarted = $false
try {
    $undo = $app.UndoRecord
    if ($undo -and -not $undo.IsRecordingCustomRecord) {
        $undo.StartCustomRecord("SnapMatrix #$($d.seq)")
        $undoStarted = $true
    }
} catch {}
try {
    if (!$table) {
        if ($d.slot -ne 0) { throw 'Missing SnapMatrix page for this slot' }
        if ($doc.Content.End -gt 1) {
            $end = $doc.Content.End - 1
            # InsertBreak also creates a blank paragraph after a full table.
            $doc.Range($end, $end).InsertBefore([string][char]12)
        } else {
            $setup = $doc.PageSetup
            $setup.Orientation = [int]$d.landscape
            $setup.PageWidth = $d.width / 20.0
            $setup.PageHeight = $d.height / 20.0
            $setup.TopMargin = $d.margins[0] / 20.0
            $setup.RightMargin = $d.margins[1] / 20.0
            $setup.BottomMargin = $d.margins[2] / 20.0
            $setup.LeftMargin = $d.margins[3] / 20.0
        }
        $end = $doc.Content.End - 1
        $table = $doc.Tables.Add($doc.Range($end, $end), [int]$d.rows, [int]$d.cols)
        $null = $doc.Bookmarks.Add($mark, $table.Range)
        $table.AllowAutoFit = $false
        $table.Borders.Enable = 0
        $table.Columns.Width = $d.tableWidth / (20.0 * $d.cols)
        $table.Rows.AllowBreakAcrossPages = 0
        $table.TopPadding = 0
        $table.BottomPadding = 0
        $table.LeftPadding = $d.pad / 20.0
        $table.RightPadding = $d.pad / 20.0
        $trailing = $doc.Paragraphs.Last
        $rowHeight = $d.rowHeight / 20.0
        if ($trailing.LineSpacing -gt 0.1) {
            $trailing.Range.Font.Size = 1
            $trailing.SpaceBefore = 0
            $trailing.SpaceAfter = 0
            $trailing.LineSpacing = 1
            $trailing.LineSpacingRule = 4
            $rowHeight -= 1.0 / $d.rows
        }
        $table.Rows.SetHeight($rowHeight, 2)
    }
    $cell = $table.Cell([int]$d.row, [int]$d.col)
    $range = $cell.Range
    if ($range.InlineShapes.Count -or $range.Text.Trim([char[]]@(7,13)).Length) { throw 'Word slot already occupied' }
    $cell.VerticalAlignment = 1
    $range.End = $range.End - 1
    $range.Collapse(1)
    $pic = $doc.InlineShapes.AddPicture($d.png, $false, $true, $range)
    $pic.LockAspectRatio = 0
    $pic.Width = $d.cx / 12700.0
    $pic.Height = $d.cy / 12700.0
    $pic.LockAspectRatio = -1
    $pic.AlternativeText = $d.title
    if ($null -ne $d.caption) {
        $tail = $pic.Range
        $tail.Collapse(0)
        $tail.InsertAfter([char]13 + [string]$d.caption)
    }
    $cell.Range.Font.Size = 9
    $para = $cell.Range.ParagraphFormat
    $para.Alignment = 1
    $para.SpaceBefore = 0
    $para.SpaceAfter = 0
    $para.LineSpacingRule = 0
} finally {
    if ($undoStarted) { try { $undo.EndCustomRecord() } catch {} }
}
"#;

const EXCEL: &str = r#"
$app = $null
foreach ($progId in @('Excel.Application', 'Ket.Application', 'Et.Application')) {
    try {
        $app = [Runtime.InteropServices.Marshal]::GetActiveObject($progId)
        if ($app) { break }
    } catch {}
}
if (-not $app) { throw 'No active Microsoft Excel or WPS Spreadsheets instance found' }
$book = $null
foreach ($candidate in $app.Workbooks) {
    if ($candidate.FullName -ieq [IO.Path]::GetFullPath($d.path)) { $book = $candidate; break }
}
if (!$book -or $book.ReadOnly) { throw 'Target workbook is not open for editing' }
$sheet = $null
foreach ($candidate in $book.Worksheets) {
    if ($candidate.Name -ieq $d.sheet) { $sheet = $candidate; break }
}
if (!$sheet) {
    $sheet = $book.Worksheets.Add([Type]::Missing, $book.Worksheets.Item($book.Worksheets.Count))
    $sheet.Name = $d.sheet
}
$start = $sheet.Cells.Item([int]$d.row, [int]$d.col)
$area = $start.Resize([int]$d.rows, [int]$d.cols)
$pad = $d.margin * 0.75
if (-not ($area.Width -gt (2.0 * $pad) -and $area.Height -gt (2.0 * $pad))) { throw 'Image margin exceeds range' }
$availW = $area.Width - 2.0 * $pad
$availH = $area.Height - 2.0 * $pad
$scale = [Math]::Min($availW / [double]$d.imgW, $availH / [double]$d.imgH)
$picW = [double]$d.imgW * $scale
$picH = [double]$d.imgH * $scale
$picLeft = $area.Left + ($area.Width - $picW) / 2.0
$picTop = $area.Top + ($area.Height - $picH) / 2.0
$pic = $sheet.Shapes.AddPicture($d.png, 0, -1, $picLeft, $picTop, $picW, $picH)
$pic.LockAspectRatio = -1
if ($d.moveOnly) { $pic.Placement = 2 } else { $pic.Placement = 1 }
$pic.AlternativeText = $d.title
foreach ($write in $d.cells) {
    $cell = $sheet.Range($write.address)
    $cell.NumberFormat = '@'
    $cell.Value2 = [string]$write.value
}
"#;

/// The live index is zero based and independent of the file naming sequence.
pub fn build_word_com_script(
    rule: &WordLayoutRule,
    png_path: &Path,
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
) -> String {
    let shot = Shot::new(meta, seq);
    let Ok(grid) = Grid::new(rule) else {
        return "throw 'Invalid Word layout'".into();
    };
    let Ok((cx, cy)) = grid.extent(&shot) else {
        return "throw 'Invalid image dimensions'".into();
    };
    let slot = index % rule.slots_per_page();
    let page = u64::from(index / rule.slots_per_page()) + 1;
    script(
        json!({
            "path":rule.docx_path, "png":png_path, "title":shot.title, "seq":seq,
            "table":format!("SnapMatrix {page}"),"slot":slot,
            "width":grid.page[0],"height":grid.page[1],"landscape":grid.page[0]>grid.page[1],
            "margins":grid.margins, "pad":grid.pad, "rows":grid.rows, "cols":grid.cols,
            "tableWidth":grid.table_width,"rowHeight":grid.row_height,
            "row":slot/grid.cols+1,"col":slot%grid.cols+1,"cx":cx,"cy":cy,
            "caption":rule.caption_template.as_ref().map(|t|shot.expand(t))
        }),
        WORD,
    )
}

pub fn build_excel_com_script(
    rule: &ExcelLayoutRule,
    png_path: &Path,
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
) -> String {
    let shot = Shot::new(meta, seq);
    if shot.width == 0 || shot.height == 0 {
        return "throw 'Invalid image dimensions'".into();
    }
    let Ok((sheet, coord)) = checked_slot(rule, index) else {
        return "throw 'Invalid Excel layout'".into();
    };
    let Ok(cells) = companions(rule, coord, &shot) else {
        return "throw 'Invalid Excel companion cell'".into();
    };
    let cells = cells
        .into_iter()
        .map(|(coord, value)| json!({"address":coord.to_a1(),"value":value}))
        .collect::<Vec<_>>();
    script(
        json!({
            "path":rule.xlsx_path,"png":png_path,"title":shot.title,"sheet":sheet_name(rule,sheet+1),
            "imgW":meta.width_px,"imgH":meta.height_px,"seq":seq,
            "row":coord.row+1,"col":coord.col+1,"rows":rule.cell_span.0,"cols":rule.cell_span.1,
            "margin":rule.inner_margin_px,"moveOnly":rule.anchor_mode==AnchorMode::OneCellMoveOnly,
            "cells":cells
        }),
        EXCEL,
    )
}

#[cfg(windows)]
pub(crate) mod worker {
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    use std::sync::Mutex;

    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::Value;
    use snap_types::SnapError;

    use crate::package::error;

    // Run each script in a child scope. Only protocol replies go to stdout.
    const LOOP: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
while ($null -ne ($line = [Console]::In.ReadLine())) {
    try {
        $source = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($line))
        $null = & ([ScriptBlock]::Create($source)) *>&1
        $reply = @{ok = $true}
    } catch {
        $reply = @{ok = $false; err = $_.Exception.Message}
    }
    [Console]::WriteLine((ConvertTo-Json -InputObject $reply -Compress))
    $Error.Clear()
}
"#;

    struct ComWorker {
        child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    }

    impl ComWorker {
        fn start() -> Result<Self, SnapError> {
            let root = std::env::var_os("SystemRoot").ok_or_else(|| error("SystemRoot missing"))?;
            let mut child = Command::new(
                Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
            )
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", LOOP])
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(error)?;
            Ok(Self {
                input: child.stdin.take().expect("piped stdin"),
                output: BufReader::new(child.stdout.take().expect("piped stdout")),
                child,
            })
        }

        fn request(&mut self, line: &[u8]) -> io::Result<String> {
            self.input.write_all(line)?;
            self.input.flush()?;
            let mut reply = String::new();
            if self.output.read_line(&mut reply)? == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            Ok(reply)
        }
    }

    impl Drop for ComWorker {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    static LIVE_COM_WORKER: Mutex<Option<ComWorker>> = Mutex::new(None);

    pub(crate) fn execute(script: &str) -> Result<(), SnapError> {
        let mut line = STANDARD.encode(script);
        line.push('\n');
        let mut worker = LIVE_COM_WORKER.lock().map_err(error)?;
        for attempt in 0..=1 {
            if worker.is_none() {
                *worker = Some(ComWorker::start()?);
            }
            match worker.as_mut().unwrap().request(line.as_bytes()) {
                Ok(reply) => {
                    // A COM error is a completed request, never a reason to replay it.
                    let reply: Value = serde_json::from_str(&reply).map_err(error)?;
                    return match reply["ok"].as_bool() {
                        Some(true) => Ok(()),
                        _ => Err(error(
                            reply["err"].as_str().unwrap_or("Invalid COM worker reply"),
                        )),
                    };
                }
                Err(e) => {
                    *worker = None;
                    if attempt == 1 {
                        return Err(error(e));
                    }
                }
            }
        }
        unreachable!()
    }
}

#[cfg(windows)]
fn run_live(
    target: OfficeTarget<'_>,
    png: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
) -> Result<OfficeInsertReport, SnapError> {
    use std::io::Write;
    let mut image = tempfile::Builder::new()
        .suffix(".png")
        .tempfile()
        .map_err(error)?;
    image.write_all(png).map_err(error)?;
    let image = image.into_temp_path();
    let script = match target {
        OfficeTarget::Word(rule) => build_word_com_script(rule, &image, meta, seq, index),
        OfficeTarget::Excel(rule) => build_excel_com_script(rule, &image, meta, seq, index),
    };
    worker::execute(&script)?;
    Ok(OfficeInsertReport::LiveCom)
}

#[cfg(not(windows))]
fn run_live(
    _: OfficeTarget<'_>,
    _: &[u8],
    _: &CapturedFrameMeta,
    _: u32,
    _: u32,
) -> Result<OfficeInsertReport, SnapError> {
    Err(error("Live Office COM requires Windows"))
}

/// Dispatch a single sink. Offline position comes from the package, while
/// live_index is the number of previous inserts in the open target.
pub fn dispatch_office_capture(
    target: OfficeTarget<'_>,
    png_bytes: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
    live_index: u32,
) -> Result<OfficeInsertReport, SnapError> {
    let (path, policy) = match target {
        OfficeTarget::Word(r) => (&r.docx_path, r.route_policy),
        OfficeTarget::Excel(r) => (&r.xlsx_path, r.route_policy),
    };
    let locked = is_file_locked(path);
    if select_route(policy, locked) == OfficeRoute::LiveCom {
        if path.to_str().is_none()
            || meta.width_px == 0
            || meta.height_px == 0
            || !png_bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            return Err(error("Invalid target path or PNG frame"));
        }
        return run_live(target, png_bytes, meta, seq, live_index);
    }
    if locked {
        return Err(error("Offline Office target is locked"));
    }
    match target {
        OfficeTarget::Word(r) => {
            append_image_to_docx(r, png_bytes, meta, seq).map(OfficeInsertReport::Word)
        }
        OfficeTarget::Excel(r) => {
            append_image_to_xlsx(r, png_bytes, meta, seq).map(OfficeInsertReport::Excel)
        }
    }
}
