$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
function Select-ActiveAdapter {
    if (@(Get-DnsClientNrptPolicy -Effective).Count) { throw 'NRPT policy detected' }
    $routes = @(Get-NetRoute | Where-Object { $_.DestinationPrefix -in @('0.0.0.0/0','::/0') } |
        Select-Object -ExpandProperty InterfaceIndex -Unique)
    if ($routes.Count -ne 1) { throw 'Expected one default interface' }
    $nic = Get-NetAdapter -InterfaceIndex $routes[0]
    if (!$nic.HardwareInterface -or $nic.Status -ne 'Up') { throw 'Not an active physical network adapter' }
    $other = @(Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and $_.ifIndex -ne $nic.ifIndex } |
        ForEach-Object { Get-DnsClientServerAddress -InterfaceIndex $_.ifIndex } |
        ForEach-Object { $_.ServerAddresses } | Where-Object { $_ -and $_ -notlike 'fec0:0:0:ffff::*' })
    if ($other.Count) { throw 'Other active DNS adapters detected' }
    return $nic
}
function Read-Family($nic, $version) {
    $family = "IPv$version"
    $service = if ($version -eq 4) { 'Tcpip' } else { 'Tcpip6' }
    $guid = ([guid]$nic.InterfaceGuid).ToString('B')
    $key = "HKLM:\SYSTEM\CurrentControlSet\Services\$service\Parameters\Interfaces\$guid"
    $property = Get-ItemProperty -LiteralPath $key
    $static = @($property.NameServer -split '[,;\s]+' | Where-Object { $_ })
    $entry = Get-DnsClientServerAddress -InterfaceIndex $nic.ifIndex -AddressFamily $family
    $servers = @($entry.ServerAddresses | Where-Object { $_ -and $_ -notlike 'fec0:0:0:ffff::*' })
    if ($static.Count -and (($static -join ',') -ne ($servers -join ','))) {
        throw "Managed or unsupported DNS settings on $family"
    }
    return @{version=$version;servers=$servers;auto=($static.Count -eq 0)}
}
if ($null -eq $snapshot) {
    $nic = Select-ActiveAdapter
    $families = @(foreach ($v in 4,6) {
        if (Get-NetIPInterface -InterfaceIndex $nic.ifIndex | Where-Object { $_.AddressFamily -eq "IPv$v" }) {
            Read-Family $nic $v
        }
    })
    @{guid=([guid]$nic.InterfaceGuid).ToString();name=$nic.Name;families=$families} | ConvertTo-Json -Compress -Depth 5
} else {
    $nic = @(Get-NetAdapter | Where-Object { [guid]$_.InterfaceGuid -eq [guid]$snapshot.guid })
    if ($nic.Count -ne 1) { throw 'Original adapter unavailable' }
    $nic = $nic[0]
    if ($enable -and (Select-ActiveAdapter).ifIndex -ne $nic.ifIndex) { throw 'Default route changed' }
    $failures = @()
    foreach ($old in $snapshot.families) {
        try {
            $v = $old.version
            $local = if ($v -eq 4) { '127.0.0.1' } else { '::1' }
            $current = Read-Family $nic $v
            $owned = !$current.auto -and ($current.servers -join ',') -eq $local
            $same = $current.auto -eq $old.auto -and (($current.servers -join ',') -eq ($old.servers -join ','))
            if (($enable -and $owned) -or (!$enable -and ($same -or ($old.auto -and $current.auto)))) { continue }
            if (($enable -and !$same) -or (!$enable -and !$owned)) { throw "External DNS change on IPv$v" }
            $entry = Get-DnsClientServerAddress -InterfaceIndex $nic.ifIndex -AddressFamily "IPv$v"
            if (!$enable -and $old.auto) {
                $entry | Set-DnsClientServerAddress -ResetServerAddresses
            } else {
                $values = if ($enable) { $local } else { $old.servers }
                $entry | Set-DnsClientServerAddress -ServerAddresses $values
            }
            $after = Read-Family $nic $v
            if ($enable) {
                if ($after.auto -or ($after.servers -join ',') -ne $local) { throw "Apply failed on IPv$v" }
            } elseif ($after.auto -ne $old.auto -or (!$old.auto -and ($after.servers -join ',') -ne ($old.servers -join ','))) {
                throw "Recovery failed on IPv$v"
            }
        } catch {
            if ($enable) { throw }
            $failures += $_.Exception.Message
        }
    }
    if ($failures.Count) { throw ($failures -join '; ') }
}
