# Cài (hoặc gỡ) đường hầm WireGuard mà nút "VPN USA" của Tasba bật tắt.
#   setup-vpn.ps1 -Conf <file.conf> -User <SID>    cài hoặc thay đường hầm, để ở trạng thái tắt
#   setup-vpn.ps1 -Remove                          gỡ đường hầm và cấu hình
# Phải chạy bằng quyền quản trị. Không bao giờ in khoá riêng.
param([string]$Conf, [string]$User, [switch]$Remove, [string]$Log)
$ErrorActionPreference = 'Stop'
$name = 'pilune-usa'
$svc  = "WireGuardTunnel`$$name"
$wg   = "$env:ProgramFiles\WireGuard\wireguard.exe"
$dir  = "$env:ProgramData\PiluneVpn"
$dest = "$dir\$name.conf"

function Say([string]$m) { $m; if ($Log) { Add-Content -LiteralPath $Log -Value $m -Encoding utf8 } }
function Get-State { $s = Get-Service -Name $svc -ErrorAction SilentlyContinue; if ($s) { "$($s.Status)" } else { 'None' } }
function Wait-State([string]$want) { for ($i = 0; $i -lt 60 -and (Get-State) -ne $want; $i++) { Start-Sleep -Milliseconds 250 }; (Get-State) -eq $want }
function Remove-Tunnel {
    if ((Get-State) -ne 'None') {
        Start-Process $wg -ArgumentList '/uninstalltunnelservice', $name -Wait
        if (-not (Wait-State 'None')) { throw 'Không gỡ được kết nối cũ. Khởi động lại máy rồi thử lại.' }
    }
}
# Chỉ nhận các mục một máy khách thường cần. PreUp, PostUp... chạy bằng quyền SYSTEM nên bị từ chối.
function Test-Conf([string[]]$lines) {
    $allowed = @{ Interface = 'PrivateKey', 'Address', 'DNS', 'MTU', 'ListenPort'; Peer = 'PublicKey', 'PresharedKey', 'AllowedIPs', 'Endpoint', 'PersistentKeepalive' }
    $section = ''; $seen = @()
    foreach ($raw in $lines) {
        $l = ($raw -replace '#.*$', '').Trim()
        if (-not $l) { continue }
        if ($l -match '^\[(Interface|Peer)\]$') { $section = $Matches[1]; $seen += "[$section]"; continue }
        if ($l -notmatch '^(\w+)\s*=\s*\S') { throw 'File này không phải cấu hình WireGuard.' }
        if (-not $section -or $allowed[$section] -notcontains $Matches[1]) { throw "File có mục không được phép: $($Matches[1])" }
        $seen += $Matches[1]
    }
    foreach ($k in '[Interface]', 'PrivateKey', 'Address', '[Peer]', 'PublicKey', 'AllowedIPs', 'Endpoint') { if ($seen -notcontains $k) { throw "File cấu hình thiếu mục $k" } }
}

try {
    if (-not $Remove) {
        $lines = [IO.File]::ReadAllLines($Conf)
        Test-Conf $lines
        if ($User -notmatch '^S-1-(5-21|12-1)-[\d-]+$') { throw 'Không đọc được tài khoản Windows đang dùng.' }
    }
    $me = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Bước này cần quyền admin.' }
    if (-not (Test-Path -LiteralPath $wg)) { throw 'Máy chưa cài WireGuard.' }
    if ($Remove) {
        Remove-Tunnel
        if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force -Confirm:$false }
        Say 'Đã gỡ VPN USA.'
        return
    }

    Remove-Tunnel
    # Chỉ SYSTEM và quản trị viên đọc được thư mục, đặt quyền trước khi chép khoá vào.
    New-Item -ItemType Directory -Force $dir | Out-Null
    & icacls.exe $dir /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
    if ($LASTEXITCODE) { throw 'Không khoá được thư mục chứa cấu hình.' }
    [IO.File]::WriteAllLines($dest, $lines, (New-Object Text.UTF8Encoding($false)))

    Start-Process $wg -ArgumentList '/installtunnelservice', "`"$dest`"" -Wait
    if ((Get-State) -eq 'None') { throw 'WireGuard không nhận file cấu hình này.' }
    # Tắt ngay và tắt sau mỗi lần khởi động máy: chỉ nút trong Tasba mới bật.
    [void](Wait-State 'Running')
    & sc.exe config $svc start= demand | Out-Null
    if ($LASTEXITCODE) { throw 'Không đặt được kết nối về chế độ bật bằng tay.' }
    if ((Get-State) -ne 'Stopped') { Stop-Service -Name $svc }
    if (-not (Wait-State 'Stopped')) { throw 'Kết nối không tắt được.' }

    # Tài khoản này chỉ được xem, bật và tắt đúng một dịch vụ này.
    $sd = ((& sc.exe sdshow $svc) -join '').Trim()
    $ace = "(A;;CCLCRPWPLORC;;;$User)"
    if ($sd -notmatch '^D:') { throw 'Không đọc được quyền của kết nối.' }
    if (-not $sd.Contains($ace)) {
        $cut = $sd.IndexOf('S:('); if ($cut -lt 0) { $cut = $sd.Length }
        & sc.exe sdset $svc $sd.Insert($cut, $ace) | Out-Null
        if ($LASTEXITCODE) { throw 'Không cấp được quyền bật tắt cho tài khoản này.' }
    }
    Say 'Đã cài xong VPN USA, đang tắt. Mở Tasba, bấm biểu tượng loa rồi bấm VPN USA để bật.'
} catch {
    Say "Chưa cài được: $($_.Exception.Message)"
    exit 1
}
