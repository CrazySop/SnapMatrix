# Created in a single child scope. No running application is queried.
$other = [pscustomobject]@{FullName='C:\other\audit.xlsx';ReadOnly=$false}
$office = [pscustomobject]@{Workbooks=@($other)}
$shapes = [Collections.ArrayList]::new()
Add-Member -InputObject $shapes -MemberType ScriptMethod -Name AddPicture -Value {
    param($png,$link,$embed,$left,$top,$width,$height)
    $shape = [pscustomobject]@{Left=$left;Top=$top;Width=$width;Height=$height;AlternativeText='';Title='';LockAspectRatio=0;Placement=0}
    $null = $this.Add($shape)
    return $shape
}
$start = [pscustomobject]@{Width=144;Height=60;Left=12;Top=13;HasFormula=$false;MergeCells=$false;Value2=$null}
$start | Add-Member ScriptMethod Resize { return $this }
$cells = [pscustomobject]@{Start=$start}
$cells | Add-Member ScriptMethod Item { return $this.Start }
$companion = [pscustomobject]@{HasFormula=$true;Value2=$null;MergeCells=$false;NumberFormat=''}
$tab = [pscustomobject]@{Name='Audit_01';Shapes=$shapes;Cells=$cells;Companion=$companion}
$tab | Add-Member ScriptMethod Range { return $this.Companion }
$file = [pscustomobject]@{FullName='C:\Mock\sub\..\AUDIT.xlsx';ReadOnly=$false;Worksheets=@($tab)}
$wps = [pscustomobject]@{Workbooks=@($file)}
$apps = @($office,$wps,$wps)
try { Invoke-MockInsert; throw 'formula not detected' } catch { if ($_.Exception.Message -notlike '*B6*formula*') { throw } }
if ($shapes.Count) { throw 'template changed on rejected write' }
$companion.HasFormula = $false
$file.ReadOnly = $true
try { Invoke-MockInsert; throw 'read-only accepted' } catch { if ($_.Exception.Message -notlike '*target is read-only*') { throw } }
$file.ReadOnly = $false
$apps += [pscustomobject]@{Workbooks=@([pscustomobject]@{FullName=$file.FullName;ReadOnly=$false})}
try { Invoke-MockInsert; throw 'second instance accepted' } catch { if ($_.Exception.Message -notlike 'Ambiguous Office*') { throw } }
$apps = @($office,$wps)
$first = Invoke-MockInsert
if ($first.replayed -or $first.count -ne 1 -or $shapes.Count -ne 1) { throw 'missing initial picture' }
if ($shapes[0].AlternativeText -cne 'SnapMatrix:op=sm-57-0:slot=0') { throw 'incorrect operation tag' }
$companion.Value2 = 'modified'
try { Invoke-MockInsert; throw 'partial operation accepted' } catch { if ($_.Exception.Message -notlike '*B6*partial insert*') { throw } }
$companion.Value2 = '57'
$shapes[0].Title = $shapes[0].AlternativeText
$shapes[0].AlternativeText = ''
$retry = Invoke-MockInsert
if (!$retry.replayed -or $shapes.Count -ne 1 -or $retry.next -ne 1) { throw 'duplicate replay' }
$shapes.Clear()
$companion.Value2 = $null
try { Invoke-MockInsert -Uncertain; throw 'unknown outcome replayed' } catch { if ($_.Exception.Message -notlike '*outcome unknown*') { throw } }
if ($shapes.Count) { throw 'inserted again after undo' }
$retry
