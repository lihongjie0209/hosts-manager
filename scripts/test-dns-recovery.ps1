# Run the production recovery branch with isolated adapter and registry doubles.
$ErrorActionPreference = 'Stop'
$scriptPath = Join-Path $PSScriptRoot '../src/platform/windows.ps1'
$run = [scriptblock]::Create([IO.File]::ReadAllText($scriptPath))
$id = '11111111-2222-3333-4444-555555555555'
$snapshot = @{guid=$id;tunnel=$false;families=@(
    @{version=4;auto=$true;servers=@('192.0.2.1')},
    @{version=6;auto=$false;servers=@('2001:db8::1','2001:db8::2')}
)}
$enable = $false
$values = @{
    "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{$id}"='127.0.0.1'
    "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces\{$id}"='::1'
}
function Get-NetAdapter { param([switch]$IncludeHidden) if ($script:adapter) { $script:adapter } }
function Test-Path { param($LiteralPath) $values.ContainsKey($LiteralPath) }
function Get-ItemProperty { param($LiteralPath) @{NameServer=$values[$LiteralPath]} }
function Set-ItemProperty {
    param($LiteralPath,$Name,$Value)
    if (!$values.ContainsKey($LiteralPath) -or $Name -ne 'NameServer') { throw 'bad registry write' }
    $values[$LiteralPath]=$Value
}
function Set-DnsClientServerAddress { throw 'unexpected live DNS write' }
function Expect-Failure {
    try { & $run } catch { return }
    throw 'expected recovery to refuse unsafe change'
}
$enable=$true
Expect-Failure
$enable=$false
& $run
if ($values.Values -notcontains '' -or $values.Values -notcontains '2001:db8::1,2001:db8::2') { throw 'incorrect offline restore' }
foreach ($key in @($values.Keys)) { $values[$key]='192.0.2.3' }
& $run
if (@($values.Values | Where-Object { $_ -ne '192.0.2.3' }).Count) { throw 'external settings overwritten' }
$values.Clear()
& $run
$adapter=@(@{InterfaceGuid=$id},@{InterfaceGuid=$id})
Expect-Failure
'Offline DNS recovery tests passed'
$adapter=@{InterfaceGuid=$id;Name='Mihomo';Virtual=$true;HardwareInterface=$false;ifIndex=3}
$snapshot.tunnel=$true
$snapshot.families=@(@{version=4;auto=$true;servers=@()})
$key="HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{$id}"
$values[$key]='198.18.0.2'
function Get-DnsClientServerAddress { @{ServerAddresses=@($values[$key])} }
function Get-NetIPAddress { @{IPAddress='198.18.0.1';PrefixLength=30;AddressState='Preferred'} }
& $run
$values[$key]='192.0.2.4'
Expect-Failure
'Tunnel release tests passed'
