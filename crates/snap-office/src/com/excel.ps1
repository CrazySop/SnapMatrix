$book = $target
$sheet = $null
foreach ($candidate in $book.Worksheets) {
    if ($candidate.Name -ieq $d.sheet) { $sheet = $candidate }
    foreach ($shape in $candidate.Shapes) { Register-SnapShape $shape $candidate.Name }
}
Confirm-SnapState
if ($state.replay -and $state.sheet -ine $d.sheet) { throw 'Previously inserted image is on another worksheet' }
if (!$sheet) {
    if ($book.ProtectStructure) { throw 'Protected workbook' }
    $script:mutationStarted = $true
    $sheet = $book.Worksheets.Add([Type]::Missing, $book.Worksheets.Item($book.Worksheets.Count))
    $sheet.Name = $d.sheet
}
if ($sheet.ProtectContents -or $sheet.ProtectDrawingObjects) { throw 'Protected worksheet' }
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
$pic = $state.replay
function Confirm-SnapCell($cell, $address) {
    if ($cell.HasFormula) { throw "$address contains a formula" }
    if ($null -ne $cell.Value2) { throw "$address contains a user value" }
    if ($cell.MergeCells) { throw "$address is merged" }
}
function Confirm-SnapArea($range, $address) {
    foreach ($existing in $sheet.Shapes) {
        if ($existing.Left -lt ($range.Left + $range.Width) -and ($existing.Left + $existing.Width) -gt $range.Left -and
            $existing.Top -lt ($range.Top + $range.Height) -and ($existing.Top + $existing.Height) -gt $range.Top) {
            throw "$address overlaps an existing picture"
        }
    }
}
if (!$pic) {
    Confirm-SnapCell $start $d.address
    if ($d.strict -and ($area.HasFormula -ne $false -or $area.MergeCells -ne $false -or $app.WorksheetFunction.CountA($area))) {
        foreach ($occupied in $area.Cells) { Confirm-SnapCell $occupied $occupied.Address(0,0) }
    }
    Confirm-SnapArea $area $d.address
    foreach ($write in $d.cells) {
        $cell = $sheet.Range($write.address)
        Confirm-SnapCell $cell $write.address
        Confirm-SnapArea $cell $write.address
    }
    $script:mutationStarted = $true
    $pic = $sheet.Shapes.AddPicture($d.png, 0, -1, $picLeft, $picTop, $picW, $picH)
    Set-SnapTag $pic
    $pic.LockAspectRatio = -1
    if ($d.moveOnly) { $pic.Placement = 2 } else { $pic.Placement = 1 }
    foreach ($write in $d.cells) {
        $cell = $sheet.Range($write.address)
        $cell.NumberFormat = '@'
        $cell.Value2 = [string]$write.value
    }
}
if ((Get-SnapTag $pic) -cne $tag -or [Math]::Abs($pic.Left - $picLeft) -gt 1 -or
    [Math]::Abs($pic.Top - $picTop) -gt 1 -or [Math]::Abs($pic.Width - $picW) -gt 1 -or [Math]::Abs($pic.Height - $picH) -gt 1) {
    throw 'Cannot verify Excel picture position'
}
foreach ($write in $d.cells) {
    $cell = $sheet.Range($write.address)
    if ($cell.HasFormula -or [string]$cell.Value2 -cne [string]$write.value) {
        throw "$($write.address) changed or missing; reconcile partial insert"
    }
}
Get-SnapReceipt
