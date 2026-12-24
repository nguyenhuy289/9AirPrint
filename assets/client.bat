@echo off
setlocal
title Cai may in 9AirPrint
set "SELF=%~f0"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$t=[IO.File]::ReadAllText($env:SELF,[Text.Encoding]::UTF8); Invoke-Expression $t.Substring($t.LastIndexOf('#BAT'+'DAU#'))"
exit /b
#BATDAU#
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$goc = 'http://@@BASE@@'
$ds = @(
@@LIST@@
)
$driver = 'Microsoft IPP Class Driver'
function Dung($m) { Write-Host ''; Write-Host $m; Read-Host 'Nhấn Enter để đóng' | Out-Null; exit }

$me = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  Write-Host 'Windows sẽ hỏi quyền quản trị để thêm máy in, hãy bấm Yes.'
  try { Start-Process -FilePath $env:SELF -Verb RunAs } catch { Dung 'Chưa được cấp quyền nên chưa cài.' }
  exit
}

Write-Host "Đang kết nối $goc"
try { Invoke-WebRequest "$goc/icon128.png" -UseBasicParsing -TimeoutSec 8 | Out-Null }
catch { Dung "Không kết nối được tới máy chủ in. Kiểm tra máy chủ đang bật, 9AirPrint đang chạy và hai máy cùng mạng.`n$($_.Exception.Message)" }

$coIpp = (Get-Command Add-Printer).Parameters.ContainsKey('IppURL')
$hong = @()
$i = 0
foreach ($m in $ds) {
  $i++
  $url = "$goc/ipp/print/$($m.id)"
  Write-Host "[$i/$($ds.Count)] $($m.ten)"
  $loi = @()
  $xong = $false
  try { if (Get-Printer -Name $m.ten -ErrorAction SilentlyContinue) { Remove-Printer -Name $m.ten } } catch { $loi += "Gỡ bản cũ: $($_.Exception.Message)" }
  # Cách 1: để Windows tự dò máy in IPP (Windows 11 và Windows 10 bản mới).
  if ($coIpp) {
    try { Add-Printer -Name $m.ten -IppURL $url; $xong = [bool](Get-Printer -Name $m.ten -ErrorAction SilentlyContinue) }
    catch { $loi += "Dò tự động: $($_.Exception.Message)" }
  }
  # Cách 2: gắn thẳng driver IPP có sẵn của Windows.
  if (-not $xong) {
    try {
      if (-not (Get-PrinterDriver -Name $driver -ErrorAction SilentlyContinue)) { Add-PrinterDriver -Name $driver }
      Add-Printer -Name $m.ten -DriverName $driver -PortName $url
      $xong = $true
    } catch { $loi += "Gắn driver: $($_.Exception.Message)" }
  }
  if ($xong) { Write-Host '      Xong' }
  else { $hong += $url; Write-Host '      Chưa cài được:'; $loi | ForEach-Object { Write-Host "      - $_" } }
}
if (-not $hong) { Dung "Đã cài xong $($ds.Count) máy in." }
Write-Host ''
Write-Host "Còn $($hong.Count) máy in chưa cài được. Thêm bằng tay: Printers & scanners > Add device > Add manually >"
Write-Host 'IP address or hostname, chọn Device type là IPP Device rồi dán địa chỉ:'
$hong | ForEach-Object { Write-Host "  $_" }
Start-Process 'ms-settings:printers'
Dung 'Nếu Windows báo thiếu driver IPP thì cập nhật Windows 10 lên bản 21H2 trở lên.'
