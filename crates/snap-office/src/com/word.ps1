$doc = $target
foreach ($shape in $doc.InlineShapes) { Register-SnapShape $shape $null }
Confirm-SnapState
$table = $null
$mark = $d.table.Replace(' ', '_')
if ($doc.Bookmarks.Exists($mark)) {
    $table = $doc.Bookmarks.Item($mark).Range.Tables.Item(1)
}
foreach ($part in $doc.Tables) {
    if ($part.Title -eq $d.table) {
        if ($table -and $part.Range.Start -ne $table.Range.Start) { throw 'Ambiguous SnapMatrix page' }
        $table = $part
    }
}
if ($table -and ($table.Rows.Count -ne $d.rows -or $table.Columns.Count -ne $d.cols)) {
    throw 'Word layout-version mismatch; copy as new'
}
if ($state.replay) {
    if (!$table) { throw 'Previously inserted Word page missing' }
    $range = $table.Cell([int]$d.row,[int]$d.col).Range
    if ($range.InlineShapes.Count -ne 1 -or (Get-SnapTag $range.InlineShapes.Item(1)) -cne $tag) {
        throw 'Previously inserted Word picture moved'
    }
    if ($d.caption -and !$range.Text.Contains([string]$d.caption)) { throw 'Word caption missing; reconcile partial insert' }
    return Get-SnapReceipt
}
if (!$table) {
    foreach ($used in $slots.Keys) {
        if ([Math]::Floor($used / $d.capacity) -eq [Math]::Floor($d.logical_slot / $d.capacity)) { throw 'Missing SnapMatrix page for this slot' }
    }
}
$undo = $null
$undoStarted = $false
try {
    if ($app.PSObject.Properties['UndoRecord'] -or $app -is [Collections.IDictionary]) { $undo = $app.UndoRecord }
    if ($undo -and $undo.PSObject.Methods['StartCustomRecord'] -and -not $undo.IsRecordingCustomRecord) {
        $undo.StartCustomRecord("SnapMatrix #$($d.seq)")
        $undoStarted = $true
    }
} catch {}
try {
    if (!$table) {
        if ($d.slot -ne 0 -and !$d.createPage) { throw 'Missing SnapMatrix page for this slot' }
        $setup = $doc.PageSetup
        $tableWidth = $d.tableWidth / 20.0
        $rowHeight = $d.rowHeight / 20.0
        if ($doc.Content.End -gt 1) {
            $tableWidth = [Math]::Min($tableWidth, [double]($setup.PageWidth - $setup.LeftMargin - $setup.RightMargin - $setup.Gutter))
            $rowHeight = [Math]::Min($rowHeight, [double](($setup.PageHeight - $setup.TopMargin - $setup.BottomMargin - 0.1) / $d.rows))
            if ($tableWidth / $d.cols -le $d.pad / 10.0 -or $rowHeight -le ($d.pad / 10.0 + $d.captionHeight + 1)) {
                throw 'Word grid exceeds the template section'
            }
            $end = $doc.Content.End - 1
            $script:mutationStarted = $true
            $doc.Range($end, $end).InsertBefore([string][char]12)
        } else {
            $script:mutationStarted = $true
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
        try { $table.Title = $d.table } catch {}
        $table.AllowAutoFit = $false
        $table.Borders.Enable = 0
        $table.Columns.Width = $tableWidth / $d.cols
        $table.Rows.AllowBreakAcrossPages = 0
        $table.TopPadding = 0
        $table.BottomPadding = 0
        $table.LeftPadding = $d.pad / 20.0
        $table.RightPadding = $d.pad / 20.0
        $trailing = $doc.Paragraphs.Last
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
    $fitW = ($cell.Width - $d.pad / 10.0) * 12700.0 / $d.cx
    $fitH = ($cell.Height - $d.pad / 10.0 - $d.captionHeight) * 12700.0 / $d.cy
    $fit = [Math]::Min(1.0,[Math]::Min([double]$fitW,[double]$fitH))
    if ($fit -le 0) { throw 'Word cell too small' }
    $script:mutationStarted = $true
    $cell.VerticalAlignment = 1
    $range.End = $range.End - 1
    $range.Collapse(1)
    $pic = $doc.InlineShapes.AddPicture($d.png, $false, $true, $range)
    Set-SnapTag $pic
    $pic.LockAspectRatio = 0
    $pic.Width = $d.cx / 12700.0 * $fit
    $pic.Height = $d.cy / 12700.0 * $fit
    $pic.LockAspectRatio = -1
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
    if ($cell.Range.InlineShapes.Count -ne 1 -or (Get-SnapTag $cell.Range.InlineShapes.Item(1)) -cne $tag) {
        throw 'Cannot verify Word picture position'
    }
    Get-SnapReceipt
} finally {
    if ($undoStarted) {
        try { if ($undo.PSObject.Methods['EndCustomRecord']) { $undo.EndCustomRecord() } } catch {}
    }
}
