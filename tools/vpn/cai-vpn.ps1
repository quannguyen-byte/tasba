# Phần người dùng bấm: chọn file .conf, xin quyền admin một lần, rồi báo kết quả.
# Đọc tài khoản trước khi xin quyền, vì cửa sổ admin có thể chạy bằng tài khoản khác.
param([switch]$Remove)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$title = 'VPN USA cho Tasba'
function Show([string]$m, [string]$icon) { [void][Windows.Forms.MessageBox]::Show($m, $title, 'OK', $icon) }

if (-not (Test-Path -LiteralPath "$env:ProgramFiles\WireGuard\wireguard.exe")) {
    Show 'Máy chưa cài WireGuard. Trang tải chính thức sẽ mở ra; cài xong thì chạy lại file này.' 'Warning'
    Start-Process 'https://www.wireguard.com/install/'
    exit 1
}
$log = Join-Path $env:TEMP "tasba-vpn-$PID.log"
$run = "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$PSScriptRoot\setup-vpn.ps1`" -Log `"$log`""
if ($Remove) {
    $run += ' -Remove'
} else {
    $pick = New-Object Windows.Forms.OpenFileDialog
    $pick.Title = 'Chọn file .conf tải từ Proton VPN'
    $pick.Filter = 'WireGuard (*.conf)|*.conf'
    $pick.InitialDirectory = Join-Path $env:USERPROFILE 'Downloads'
    if ($pick.ShowDialog() -ne 'OK') { exit 1 }
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $run += " -Conf `"$($pick.FileName)`" -User $sid"
}
try {
    $p = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -ArgumentList $run -Wait -PassThru
} catch {
    Show 'Bạn chưa đồng ý quyền admin nên chưa có gì thay đổi.' 'Warning'
    exit 1
}
$said = if (Test-Path -LiteralPath $log) { (Get-Content -LiteralPath $log -Encoding UTF8) -join "`n" } else { 'Không chạy được bước cài.' }
Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
Show $said $(if ($p.ExitCode) { 'Error' } else { 'Information' })
exit $p.ExitCode
