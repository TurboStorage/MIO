$ErrorActionPreference = 'SilentlyContinue'
$WarningPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'
$items = New-Object System.Collections.Generic.List[object]
function Add-Item($id, $group, $title, $value, $status, $why, $howRead, $howSet) {
  $items.Add([ordered]@{ id = $id; group = $group; title = $title; value = "$value"; status = $status; why = $why; read = $howRead; set = $howSet })
}

# --- NVMe driver
$ctl = Get-CimInstance Win32_PnPSignedDriver | Where-Object { $_.DeviceName -match 'NVM Express|NVMe' -and $_.DeviceClass -in @('SCSIADAPTER', 'DISKDRIVE', 'HDC') }
if ($ctl) {
  $txt = ($ctl | ForEach-Object { "$($_.DeviceName): $($_.DriverProviderName) $($_.DriverVersion) ($($_.InfName))" } | Select-Object -Unique) -join "`n"
  $vendor = $ctl | Where-Object { $_.DriverProviderName -notmatch 'Microsoft' }
  $st = if ($vendor) { 'note' } else { 'ok' }
  Add-Item 'nvme-driver' 'Storage stack' 'NVMe driver in use' $txt $st 'The Windows in-box NVMe driver and a vendor driver can differ a lot in IOPS and CPU use. Microsoft documents a faster native NVMe stack for Windows Server 2025 (up to about 80% more 4K random read IOPS on a very large server); client Windows 11 gains are reported to be much smaller and the registry switch is not supported there.' 'Device Manager > Storage controllers > Standard NVM Express Controller > Driver > Driver Details' 'Nothing to set here. Only change the driver stack if a vendor documents it for your drive.'
} else {
  Add-Item 'nvme-driver' 'Storage stack' 'NVMe driver in use' 'No NVMe controller found' 'unknown' 'Only NVMe drives have this driver choice.' 'Device Manager > Storage controllers' ''
}

# --- TRIM
$trim = (fsutil behavior query DisableDeleteNotify 2>&1) -join ' '
$trimOn = $trim -match 'NTFS DisableDeleteNotify\s*=\s*0' -or $trim -match 'DisableDeleteNotify\s*=\s*0'
$trimOff = $trim -match 'NTFS DisableDeleteNotify\s*=\s*1' -or ($trim -match 'DisableDeleteNotify\s*=\s*1' -and -not $trimOn)
Add-Item 'trim' 'File system' 'TRIM (delete notifications)' $(if ($trimOff) { 'Disabled' } elseif ($trimOn) { 'Enabled' } else { $trim.Trim() }) $(if ($trimOff) { 'warn' } elseif ($trimOn) { 'ok' } else { 'unknown' }) 'TRIM tells the SSD which blocks are free, which keeps long-run write speed consistent. It should be on for SSDs.' 'fsutil behavior query DisableDeleteNotify' 'fsutil behavior set DisableDeleteNotify 0   (admin; takes effect without a restart)'

# --- last access, 8.3
$la = (fsutil behavior query disablelastaccess 2>&1) -join ' '
Add-Item 'lastaccess' 'File system' 'NTFS last-access updates' $la.Trim() 'info' 'Updating a "last accessed" time on every read adds small writes. Modern Windows manages this itself; the effect on SSD speed is small.' 'fsutil behavior query disablelastaccess' 'fsutil behavior set disablelastaccess 1   (admin; Microsoft says restart). Some backup tools use last-access times.'
$d83 = (fsutil behavior query disable8dot3 2>&1) -join ' '
Add-Item 'dot3' 'File system' '8.3 short file names' $d83.Trim() 'info' 'A second directory entry per file. Matters only for folders with huge numbers of files.' 'fsutil behavior query disable8dot3' 'fsutil behavior set disable8dot3 1   (admin; applies to new files; very old installers may rely on short names)'

# --- volumes: file system, cluster, alignment
$vols = Get-CimInstance Win32_Volume | Where-Object { $_.DriveLetter -and $_.DriveType -eq 3 }
$parts = Get-CimInstance Win32_DiskPartition
$vt = foreach ($v in $vols) {
  $mis = ''
  $p = Get-Partition -DriveLetter $v.DriveLetter[0] -ErrorAction SilentlyContinue
  if ($p -and ($p.Offset % 1MB) -ne 0) { $mis = ' (partition NOT 1 MiB aligned)' }
  "$($v.DriveLetter) $($v.FileSystem), $([int]($v.BlockSize/1024)) KB clusters$mis"
}
$anyMis = ($vt -join ' ') -match 'NOT'
Add-Item 'volumes' 'File system' 'File systems, cluster size, alignment' ($vt -join "`n") $(if ($anyMis) { 'warn' } else { 'ok' }) 'File-based tests depend on cluster size; a partition that does not start on a 1 MiB boundary can cost speed. Windows aligns new partitions correctly.' 'Get-Volume; Get-Partition | Select DriveLetter,Offset' 'Cluster size is fixed when a volume is formatted.'

# --- Dev Drive
$dd = (fsutil devdrv query 2>&1) -join ' '
Add-Item 'devdrive' 'File system' 'Dev Drive' ($dd.Trim()) 'info' 'A Dev Drive is a ReFS volume that Defender can scan more lightly. It helps developer builds, not raw SSD speed.' 'fsutil devdrv query' 'Needs a reformat of a volume (50 GB or more): Format-Volume -DriveLetter X -DevDrive. Not changed by MapIO.'

# --- Defender
$mp = Get-MpComputerStatus
if ($mp) {
  Add-Item 'defender' 'Antivirus' 'Defender real-time protection' $(if ($mp.RealTimeProtectionEnabled) { 'On' } else { 'Off' }) $(if ($mp.RealTimeProtectionEnabled) { 'note' } else { 'ok' }) 'Real-time scanning is part of every file open and write. File-based tests (including MapIO''s) pay for it, mostly with many small files. Large-block speed is barely affected.' 'Get-MpComputerStatus; Get-MpPreference | Select ExclusionPath' 'To keep a test folder out of scanning (admin): Add-MpPreference -ExclusionPath <folder>. Only do this for a folder you control.'
}


# --- raw readings for the newer checks. Each one is read on its own and fails soft: the Rust side (tuning.rs) turns the
# text into rows and shows Unknown with the reason when a reading failed. Nothing below changes a setting.
function Get-Reading([scriptblock]$block) {
  try { return [ordered]@{ text = ((& $block) | Out-String).Trim(); error = $null } }
  catch { return [ordered]@{ text = ''; error = $_.Exception.Message } }
}
# Letters of the fixed NTFS-or-other volumes with a drive letter, C: first, at most eight.
$letters = @(Get-CimInstance Win32_Volume -Filter 'DriveType=3' -ErrorAction SilentlyContinue | Where-Object { $_.DriveLetter } | ForEach-Object { "$($_.DriveLetter)" } | Sort-Object | Select-Object -First 8)

$raw = @{}
$raw['power_scheme'] = Get-Reading { powercfg /getactivescheme }
$raw['aspm'] = Get-Reading { powercfg /query SCHEME_CURRENT SUB_PCIEXPRESS ASPM }

# Disks: NVMe or SSD. Cache and power-loss protection come from the storage API; the flush setting comes from the
# disk's device key (read only). Any failure stays on that disk's row.
$disks = @()
try {
  $wmiDisks = @{}
  foreach ($w in @(Get-CimInstance Win32_DiskDrive -ErrorAction Stop)) { $wmiDisks["$($w.Index)"] = $w }
  foreach ($d in @(Get-PhysicalDisk -ErrorAction Stop | Where-Object { $_.BusType -eq 'NVMe' -or $_.MediaType -eq 'SSD' })) {
    $entry = [ordered]@{ index = [int]$d.DeviceId; name = "$($d.FriendlyName)"; cache = $null; plp = $null; flush_raw = $null; error = $null }
    try {
      $a = $d | Get-StorageAdvancedProperty -ErrorAction Stop
      if ($null -ne $a.IsDeviceCacheEnabled) { $entry.cache = [bool]$a.IsDeviceCacheEnabled }
      if ($null -ne $a.IsPowerProtected) { $entry.plp = [bool]$a.IsPowerProtected }
    } catch { $entry.error = $_.Exception.Message }
    try {
      $wmi = $wmiDisks["$($d.DeviceId)"]
      if ($wmi -and $wmi.PNPDeviceID) {
        $key = "HKLM:\SYSTEM\CurrentControlSet\Enum\$($wmi.PNPDeviceID)\Device Parameters\Disk"
        $p = Get-ItemProperty -Path $key -Name UserWriteCacheSetting -ErrorAction SilentlyContinue
        # The key exists only after someone changed the policy; a missing key or value means the Windows default.
        $entry.flush_raw = if ($p -and $null -ne $p.UserWriteCacheSetting) { [int]$p.UserWriteCacheSetting } else { 'not set' }
      }
    } catch { }
    $disks += $entry
  }
} catch { $disks += [ordered]@{ index = -1; name = 'Disks'; cache = $null; plp = $null; flush_raw = $null; error = $_.Exception.Message } }
$raw['disks'] = @($disks)

# BypassIO per volume: the fsutil text is parsed in Rust (it names the vetoing driver and reason).
$raw['bypassio'] = @(foreach ($l in $letters) {
  $r = Get-Reading { fsutil bypassio state "$l" }
  # Without administrator rights fsutil answers "Access is denied"; that is a reason, not a BypassIO state.
  $err = $r.error
  if (-not $err -and $r.text -match 'Access is denied') { $err = 'fsutil needs administrator rights' }
  [ordered]@{ letter = "$l"; text = $r.text; error = $err }
})

# Search: the service state and whether each volume is indexed.
$search = [ordered]@{ service = $null; start = $null; error = $null; volumes = @() }
try { $svc = Get-Service -Name WSearch -ErrorAction Stop; $search.service = "$($svc.Status)"; $search.start = "$($svc.StartType)" } catch { $search.error = $_.Exception.Message }
$search.volumes = @(foreach ($v in @(Get-CimInstance Win32_Volume -Filter 'DriveType=3' -ErrorAction SilentlyContinue | Where-Object { $_.DriveLetter -and ($letters -contains $_.DriveLetter) })) {
  [ordered]@{ letter = "$($v.DriveLetter)"; indexed = $(if ($null -ne $v.IndexingEnabled) { [bool]$v.IndexingEnabled } else { $null }) }
})
$raw['search'] = $search

# Scheduled Optimize Drives: the task state (Ready, Running, Queued or Disabled).
$raw['defrag'] = Get-Reading { (Get-ScheduledTask -TaskPath '\Microsoft\Windows\Defrag\' -TaskName 'ScheduledDefrag' -ErrorAction Stop).State }

# Storage Sense: value 01 under StoragePolicy (1 on, 0 off). A missing key means Windows has never set it.
$ss = [ordered]@{ value = $null; error = $null }
try {
  $p = Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy' -Name '01' -ErrorAction SilentlyContinue
  if ($p) { $ss.value = [int]$p.'01' }
} catch { $ss.error = $_.Exception.Message }
$raw['storage_sense'] = $ss

[ordered]@{ items = @($items.ToArray()); raw = $raw } | ConvertTo-Json -Depth 6 -Compress
