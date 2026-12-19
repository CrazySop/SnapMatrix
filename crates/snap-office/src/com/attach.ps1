function Get-SnapPath([string]$path) {
    if ($path.StartsWith('\\?\UNC\', [StringComparison]::OrdinalIgnoreCase)) {
        $path = '\\' + $path.Substring(8)
    } elseif ($path.StartsWith('\\?\')) {
        $path = $path.Substring(4)
    }
    [IO.Path]::GetFullPath($path)
}

function Get-SnapApps {
    # A ProgID exposes only one ROT object. Additional Office processes can
    # expose their existing document windows through the native object model.
    $ids = if ($wordTarget) {
        @('Word.Application', 'Kwps.Application', 'Wps.Application')
    } else {
        @('Excel.Application', 'Ket.Application', 'Et.Application')
    }
    foreach ($progId in $ids) {
        try {
            $running = [Runtime.InteropServices.Marshal]::GetActiveObject($progId)
            if ($running) { Write-Output -NoEnumerate $running }
        } catch {
            # MK_E_UNAVAILABLE / REGDB_E_CLASSNOTREG / CO_E_CLASSSTRING
            if ($_.Exception.GetBaseException().HResult -notin @(-2147221021,-2147221164,-2147221005)) { throw }
        }
    }
    $processName = if ($wordTarget) { 'WINWORD' } else { 'EXCEL' }
    $instances = @(Get-Process -Name $processName -ErrorAction SilentlyContinue)
    if ($instances.Count -lt 2) { return }
    if (-not ('SnapMatrix.NativeWindows' -as [type])) {
        Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
namespace SnapMatrix {
    public static class NativeWindows {
        private delegate bool Visitor(IntPtr hwnd, IntPtr param);
        [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, Visitor visit, IntPtr param);
        [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder name, int count);
        [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr hwnd, uint id, ref Guid iid, [MarshalAs(UnmanagedType.IDispatch)] out object model);
        public static object[] Models(IntPtr root, string target) {
            var models = new List<object>();
            EnumChildWindows(root, delegate(IntPtr hwnd, IntPtr unused) {
                var name = new StringBuilder(64);
                GetClassName(hwnd, name, name.Capacity);
                if (name.ToString() == target) {
                    object model;
                    Guid iid = new Guid("00020400-0000-0000-C000-000000000046");
                    if (AccessibleObjectFromWindow(hwnd, 0xfffffff0, ref iid, out model) == 0 && model != null) models.Add(model);
                }
                return true;
            }, IntPtr.Zero);
            return models.ToArray();
        }
    }
}
"@
    }
    $class = if ($wordTarget) { '_WwG' } else { 'EXCEL7' }
    foreach ($instance in $instances) {
        if ($instance.MainWindowHandle -eq 0) { continue }
        foreach ($model in [SnapMatrix.NativeWindows]::Models($instance.MainWindowHandle, $class)) {
            Write-Output -NoEnumerate $model.Application
        }
    }
}

$wordTarget = $null -ne $d.table
$targetPath = Get-SnapPath $d.path
$target = $null
$app = $null
foreach ($runningApp in Get-SnapApps) {
    $collection = if ($wordTarget) { $runningApp.Documents } else { $runningApp.Workbooks }
    foreach ($candidate in $collection) {
        if (-not [IO.Path]::IsPathRooted([string]$candidate.FullName)) { continue }
        $candidateFullName = Get-SnapPath $candidate.FullName
        if ($candidateFullName -ieq $targetPath) {
            if ($target -and -not [object]::ReferenceEquals($target, $candidate)) {
                throw 'Ambiguous Office target: multiple open documents have this full path'
            }
            $target = $candidate
            $app = $runningApp
        }
    }
}
if (!$target) { throw 'Target document is not open in a supported Office or WPS host' }
if ($target.ReadOnly -ne $false) { throw 'Office target is read-only or cannot be verified' }

$tag = "SnapMatrix:op=$($d.op_id):slot=$($d.logical_slot)"
$known = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
$slots = @{}
$state = @{ next = 0L; replay = $null; sheet = $null }
function Get-SnapTag($shape) {
    foreach ($field in @('AlternativeText','Title')) {
        try { $text = [string]$shape.$field } catch { continue }
        if ($text.StartsWith('SnapMatrix:op=')) { return $text }
    }
    return ''
}
function Register-SnapShape($shape, $sheetName) {
    $label = Get-SnapTag $shape
    if (!$label) { return }
    if ($label -cnotmatch '^SnapMatrix:op=([A-Za-z0-9_.-]{1,128}):slot=([0-9]+)$') { throw 'Invalid SnapMatrix tag' }
    $op = $Matches[1]
    $slot = [long]$Matches[2]
    if ($known.ContainsKey($op) -or $slots.ContainsKey($slot) -or $slot -ge 4294967295L) { throw 'Duplicate or invalid Office slot or operation' }
    $known.Add($op,$label)
    $slots[$slot] = $true
    $state.next = [Math]::Max([long]$state.next, ($slot + 1L))
    if ($op -ceq $d.op_id) {
        if ($label -cne $tag) { throw 'Office operation ID already used in another slot' }
        $state.replay = $shape
        $state.sheet = $sheetName
    }
}
function Confirm-SnapState {
    foreach ($previous in $d.expected) {
        if (!$known.ContainsValue($previous)) { throw 'Previous image missing or changed; reconcile undo/save before continuing' }
    }
    if (!$state.replay) {
        if ($d.reconcileOnly) { throw 'Operation outcome unknown; no matching image. Reconcile before retrying' }
        if ($d.logical_slot -lt $state.next) { throw 'Office slot is occupied or reserved' }
    }
}
function Set-SnapTag($shape) {
    try { $shape.AlternativeText = $tag } catch {}
    if ((Get-SnapTag $shape) -cne $tag) { $shape.Title = $tag }
    if ((Get-SnapTag $shape) -cne $tag) { throw 'Cannot verify Office image tag' }
}
function Get-SnapReceipt {
    $replayed = $null -ne $state.replay
    $receipt = @{ op_id = $d.op_id; logical_slot = $d.logical_slot; replayed = $replayed
       count = $known.Count + [int](!$replayed); next = [Math]::Max([long]$state.next, ([long]$d.logical_slot + 1L))
       row = $d.row; col = $d.col; sheet = $d.sheet; table = $d.table }
    if ($wordTarget) {
        $image = if ($replayed) { $state.replay } else { $pic }
        $receipt.cx = [long]($image.Width * 12700.0)
        $receipt.cy = [long]($image.Height * 12700.0)
    } else {
        if ($sheet.Name -ine $d.sheet) { throw 'Unexpected worksheet name after insertion' }
        $receipt.sheet = $sheet.Name
    }
    $receipt
}
