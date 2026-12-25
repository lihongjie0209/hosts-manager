$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
function Assert-NoNrpt {
    if (@(Get-DnsClientNrptPolicy -Effective).Count) { throw 'NRPT policy detected' }
}
function Test-ProxyTunnel($nic) {
    # A matching name alone never selects a physical adapter. Rust additionally
    # checks the advertised DNS address and verifies the responder.
    $pattern = '^(?:Meta Tunnel|Mihomo|Clash(?: Meta| Verge)?)(?: #?\d+)?$'
    return ($nic.Virtual -and !$nic.HardwareInterface -and
        ($nic.Name -match $pattern -or $nic.InterfaceDescription -match $pattern))
}
function Read-Family($nic, $version, $entry) {
    $family = "IPv$version"
    $service = if ($version -eq 4) { 'Tcpip' } else { 'Tcpip6' }
    $guid = ([guid]$nic.InterfaceGuid).ToString('B')
    $key = "HKLM:\SYSTEM\CurrentControlSet\Services\$service\Parameters\Interfaces\$guid"
    $property = Get-ItemProperty -LiteralPath $key
    $static = @($property.NameServer -split '[,;\s]+' | Where-Object { $_ })
    if ($null -eq $entry) {
        $entry = Get-DnsClientServerAddress -InterfaceIndex $nic.ifIndex -AddressFamily $family
    }
    if ($null -eq $entry) { throw 'Missing DNS entry' }
    $servers = @($entry.ServerAddresses | Where-Object { $_ -and $_ -notlike 'fec0:0:0:ffff::*' })
    if ($static.Count -and (($static -join ',') -ne ($servers -join ','))) {
        throw "Managed or unsupported DNS settings on $family"
    }
    return @{version=$version;servers=$servers;auto=($static.Count -eq 0);dhcp=($property.DhcpNameServer -join ' ')}
}
if ($null -eq $snapshot) {
    Assert-NoNrpt
    # Bulk queries avoid invoking CIM for every adapter and address family.
    $routes = @(Get-NetRoute | Where-Object { $_.DestinationPrefix -in @('0.0.0.0/0','::/0') } |
        Select-Object -ExpandProperty InterfaceIndex -Unique)
    $enabled = @{}
    foreach ($ip in Get-NetIPInterface) {
        $enabled["$($ip.InterfaceIndex):$($ip.AddressFamily)"] = $true
    }
    $entries = @{}
    foreach ($dns in Get-DnsClientServerAddress) {
        # MSFT_DNSClientServerAddress uses AF_INET (2) and AF_INET6 (23).
        if ($dns.AddressFamily -notin 2,23) { continue }
        $family = if ($dns.AddressFamily -eq 2) { 'IPv4' } else { 'IPv6' }
        $entries["$($dns.InterfaceIndex):$family"] = $dns
    }
    $adapters = @(foreach ($nic in Get-NetAdapter | Sort-Object -Property ifIndex) {
        if ($nic.Status -ne 'Up') { continue }
        $adapter = @{
            guid=([guid]$nic.InterfaceGuid).ToString()
            name=$nic.Name
            tunnel=(Test-ProxyTunnel $nic)
            smart=($nic.HardwareInterface -and !$nic.Virtual -and $nic.ifIndex -in $routes)
            families=$null
        }
        try {
            if ($adapter.tunnel) {
                $points = @(Get-NetIPAddress -InterfaceIndex $nic.ifIndex -AddressFamily IPv4 |
                    Where-Object { $_.PrefixLength -eq 30 -and $_.AddressState -eq 'Preferred' })
                if ($points.Count -eq 1) { $adapter.point = $points[0].IPAddress }
            }
            $adapter.families = @(foreach ($v in 4,6) {
                $key = "$($nic.ifIndex):IPv$v"
                if (!$enabled[$key]) { continue }
                if (!$entries[$key]) { throw 'Missing DNS entry' }
                Read-Family $nic $v $entries[$key]
            })
        } catch {
            # An unsupported adapter must not hide the other candidates.
            $adapter.families = $null
        }
        $adapter
    })
    ConvertTo-Json -InputObject $adapters -Compress -Depth 6
} else {
    $nic = @(Get-NetAdapter -IncludeHidden | Where-Object { [guid]$_.InterfaceGuid -eq [guid]$snapshot.guid })
    if (!$enable -and $nic.Count -eq 0) {
        if ($snapshot.tunnel) { return }
        # Unplugged USB adapters retain their overrides across reconnects.
        # Only restore the exact loopback marker under the saved interface GUID.
        $guid = ([guid]$snapshot.guid).ToString('B')
        foreach ($old in $snapshot.families) {
            if ($old.version -eq 4) { $service='Tcpip'; $local='127.0.0.1' }
            elseif ($old.version -eq 6) { $service='Tcpip6'; $local='::1' }
            else { throw 'Invalid IP version' }
            $key = "HKLM:\SYSTEM\CurrentControlSet\Services\$service\Parameters\Interfaces\$guid"
            if (!(Test-Path -LiteralPath $key)) { continue }
            $target = if ($old.auto) { '' } else { $old.servers -join ',' }
            if ((Get-ItemProperty -LiteralPath $key).NameServer -ne $local) { continue }
            if (Get-NetAdapter -IncludeHidden | Where-Object { [guid]$_.InterfaceGuid -eq [guid]$snapshot.guid }) {
                throw 'Adapter reconnected during recovery'
            }
            if ((Get-ItemProperty -LiteralPath $key).NameServer -ne $local) { continue }
            Set-ItemProperty -LiteralPath $key -Name NameServer -Value $target
            if ((Get-ItemProperty -LiteralPath $key).NameServer -ne $target) {
                throw 'Offline DNS recovery failed'
            }
        }
        return
    }
    if ($nic.Count -ne 1) { throw 'Original adapter unavailable' }
    $nic = $nic[0]
    if ($snapshot.tunnel -and !(Test-ProxyTunnel $nic)) { throw 'Tunnel identity changed' }
    if ($enable) {
        Assert-NoNrpt
        if ($nic.Status -ne 'Up') { throw 'Selected adapter disconnected' }
    }
    $failures = @()
    foreach ($old in $snapshot.families) {
        try {
            $v = $old.version
            $local = if ($v -eq 4) { '127.0.0.1' } else { '::1' }
            $entry = Get-DnsClientServerAddress -InterfaceIndex $nic.ifIndex -AddressFamily "IPv$v"
            $current = Read-Family $nic $v $entry
            $owned = !$current.auto -and ($current.servers -join ',') -eq $local
            $same = $current.auto -eq $old.auto -and (($current.servers -join ',') -eq ($old.servers -join ','))
            if (($enable -and $owned) -or (!$enable -and ($same -or ($old.auto -and $current.auto)))) { continue }
            # A restarted tunnel may already have restored its own /30 peer.
            if (!$enable -and $snapshot.tunnel -and $v -eq 4 -and !$owned -and $current.servers.Count -eq 1) {
                $points = @(Get-NetIPAddress -InterfaceIndex $nic.ifIndex -AddressFamily IPv4 |
                    Where-Object { $_.PrefixLength -eq 30 -and $_.AddressState -eq 'Preferred' })
                if ($points.Count -eq 1) {
                    $bytes = ([ipaddress]$points[0].IPAddress).GetAddressBytes()
                    if ($bytes[0] -eq 198 -and $bytes[1] -in 18,19 -and ($bytes[3] -band 3) -in 1,2) {
                        $bytes[3] = $bytes[3] -bxor 3
                        if ($current.servers[0] -eq ($bytes -join '.')) { continue }
                    }
                }
            }
            if (($enable -and !$same) -or (!$enable -and !$owned)) { throw "External DNS change on IPv$v" }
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
