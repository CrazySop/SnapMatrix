$pictures = [Collections.ArrayList]::new()
Add-Member -InputObject $pictures -MemberType ScriptMethod -Name AddPicture -Value {
    $shape = [pscustomobject]@{Width=20;Height=10;AlternativeText='';Title='';LockAspectRatio=0}
    $null = $this.Add($shape)
    return $shape
}
$para = [pscustomobject]@{Alignment=0;SpaceBefore=0;SpaceAfter=0;LineSpacingRule=0}
$inline = [pscustomobject]@{Items=$pictures}
$inline | Add-Member ScriptProperty Count { $this.Items.Count }
$inline | Add-Member ScriptMethod Item { param($i) $this.Items[$i - 1] }
$rng = [pscustomobject]@{InlineShapes=$inline;Text='';End=2;ParagraphFormat=$para;Font=[pscustomobject]@{Size=9}}
$rng | Add-Member ScriptMethod Collapse {}
$slot = [pscustomobject]@{Range=$rng;Width=250;Height=300;VerticalAlignment=0}
$grid = [pscustomobject]@{Title='SnapMatrix 1';Rows=@(0,1);Columns=@(0,1);Slot=$slot}
$grid | Add-Member ScriptMethod Cell { return $this.Slot }
$marks = [pscustomobject]@{}
$marks | Add-Member ScriptMethod Exists { return $false }
$file = [pscustomobject]@{FullName='C:\Mock\audit.docx';ReadOnly=$false;Tables=@($grid);InlineShapes=$pictures;Bookmarks=$marks}
$apps = @([pscustomobject]@{Documents=@($file)})
$first = Invoke-MockInsert
if ($first.replayed -or $pictures.Count -ne 1) { throw 'Word without UndoRecord could not insert' }
$retry = Invoke-MockInsert -Uncertain
if (!$retry.replayed -or $pictures.Count -ne 1 -or $retry.count -ne 1) { throw 'Word replayed image' }
$retry
