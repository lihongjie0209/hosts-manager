# 断电或进程退出后的网络恢复

Windows 和 macOS 的网卡 DNS 设置可能跨重启保留。如果本地 DNS 服务已经停止，网卡仍指向 `127.0.0.1` 或 `::1`，应用就可能无法通过域名联网。Linux 采用 NetworkManager 的临时配置，断开并重新连接通常会清除该覆盖。本版本没有安装开机恢复任务。计划关机或卸载前请先关闭全局开关。

## 优先使用本地恢复命令

在可信的程序所在目录执行。恢复命令不依赖网络或图形界面。

| 场景 | Windows PowerShell | macOS / Linux |
|---|---|---|
| 后台服务仍在运行，用原登录账号关闭 | `.\hosts-manager.exe shutdown` | `./hosts-manager shutdown` |
| 断电重启或后台已退出，Windows 需管理员 PowerShell | `.\hosts-manager.exe recover` | `sudo ./hosts-manager recover` |

- 提示服务正在运行时，用原账号执行 `shutdown`。不要删除锁文件或强制结束进程。
- `recover` 会按本机日志恢复网卡。已完成接管的 Profile 保留并暂停，系统 hosts 保持默认基线。首次接管或撤销中断时，还会尝试恢复原始 hosts。
- 完全撤销已完成的接管可在恢复联网后用原账号执行 `hosts-manager undo --confirm`。提前保留外部 hosts 改动，避免冲突。
- 沙箱使用 `hosts-manager --sandbox DIR recover`，其中 DIR 是演练时的目录。该命令不会恢复真实网卡。

## 程序无法运行时

确认后台已退出，保留以下日志。它包含原始 hosts、内部域名、Profile 和网卡快照，避免公开上传。首张网卡在 `snapshot.link`，其余网卡依次位于 `snapshot.additional`。只检查这一序列中前 `snapshot.attempted` 张可能已变更的网卡，旧版单网卡日志无此字段时仅检查第一张。请勿修改日志。若缺失、为空或网卡身份不匹配，请先向网络管理员确认原配置。勿将 `snapshot.upstreams` 直接作为静态地址填入，它可能包含 DHCP 租约提供的临时服务器。

| 系统 | 恢复日志 |
|---|---|
| Windows | `%SystemRoot%\System32\drivers\etc\hosts-manager\journal.json` |
| macOS | `/private/var/db/hosts-manager/journal.json` |
| Linux | `/var/lib/hosts-manager/journal.json` |

仅修改快照对应的网卡，并确认当前 DNS 仍为本程序设置的回环地址。如果发现其他地址或第三方管理策略，先核对外部变更，避免覆盖。

### Windows

在管理员 PowerShell 中只读检查网卡与快照。

```powershell
$path = Join-Path $env:SystemRoot 'System32\drivers\etc\hosts-manager\journal.json'
$snapshot = (Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json).snapshot
$snapshot | ConvertTo-Json -Depth 7
Get-NetAdapter | Select-Object Name, InterfaceGuid, ifIndex
Get-DnsClientServerAddress | Select-Object InterfaceIndex, AddressFamily, ServerAddresses
```

按 `guid` 找到原网卡，运行 `ncpa.cpl`，打开该网卡的属性。分别检查 TCP/IPv4 和 TCP/IPv6 属性。按 `families` 中的 `version` 选择相应协议，仅调整 DNS 部分。

- `auto=true` 时选择自动获得 DNS 服务器地址。
- `auto=false` 时按 `servers` 原顺序填写。超过两个地址时，在高级 DNS 设置中补齐。

保存后执行 `Clear-DnsClientCache`，再用 `Get-DnsClientServerAddress` 核对。

### macOS

用 `sudo plutil -extract snapshot json -o - /private/var/db/hosts-manager/journal.json` 读取快照。用 `networksetup -listnetworkserviceorder` 同时匹配 `service` 和 `device`，再在“系统设置 → 网络 → 对应服务 → 详细信息 → DNS”检查当前服务器。

- `manual` 为空时，删除程序写入的两个回环地址，重新使用网络自动分配的 DNS。
- `manual` 非空时，按原顺序恢复列表。

保存后用 `scutil --dns` 核对。若应用仍缓存旧结果，可执行 `sudo dscacheutil -flushcache` 和 `sudo killall -HUP mDNSResponder`。

### Linux

先以 `nmcli -f UUID,TYPE,DEVICE connection show --active` 核对 `uuid` 和 `device`，再用 `nmcli -f GENERAL.DEVICE,IP4.DNS,IP6.DNS device show` 查看 DNS。如果仍指向本程序，从本机桌面断开并重新连接该网络。远程会话可能因此断线。重新连接会载入原有 NetworkManager 配置。不要覆盖 `/etc/resolv.conf`，其中的 `127.0.0.53` 可能是 systemd-resolved 的正常本地地址。

## 验证

用系统解析器查询一个当前网络允许访问且未在 hosts 中配置的域名。可将下面的示例替换为内部域名。

- Windows 使用 `[System.Net.Dns]::GetHostAddresses('example.com')`
- macOS 使用 `dscacheutil -q host -a name example.com`
- Linux 使用 `getent ahosts example.com`

若已手动恢复，待程序可用后再执行一次 `recover`，让程序核对恢复日志。仍提示冲突时保留日志，检查原网卡是否更名、外部 DNS 设置是否变化，以及 hosts 是否被其他工具改写。

## 平台限制

[微软的 netsh interface 命令参考](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/netsh-interface)中，IPv4 和 IPv6 的 `set dnsservers` 均未列出 `store=active`。苹果的 [SCDynamicStoreAddTemporaryValue](https://developer.apple.com/documentation/systemconfiguration/scdynamicstoreaddtemporaryvalue%28_%3A_%3A_%3A%29) 仅能添加尚不存在的键，不能通用地替换已有的 DNS 配置。两者都无法为当前实现保证断电后的自动恢复。Linux 的 [nmcli device modify](https://networkmanager.dev/docs/api/latest/nmcli.html) 只临时修改活动连接。

### Windows 同时运行 Mihomo TUN

如果回环 UDP 和 TCP 自检成功，但系统查询没有返回预期的 192.0.2.41，请检查其他网卡提供的 DNS。系统返回代理的 Fake-IP 地址说明查询可能经由代理处理，仅凭这个结果无法判定代理拦截了回环流量。

1. 用 PowerShell 运行 `Get-DnsClientServerAddress`，核对物理网卡和代理网卡。智能选择只包含符合条件的物理网卡。
2. 新版 Windows 智能模式会在唯一的 Mihomo 虚拟网卡通过 Fake-IP 验证后自动接管，并将其作为自动上游。请在接管前确认范围，已指定的全局和 Profile 上游优先。使用自定义 Fake-IP 地址段或无法自动识别时，可在「网卡接管」手动同时选择物理网卡与代理网卡，核对目标后保存并确认接管。该选项会改写所选网卡的 DNS。若未命中规则仍需使用代理，请先确认代理 DNS 地址可独立访问，且不会使用系统 DNS 回查本服务，再将它设置为上游。默认合并的网卡上游可能优先走物理网卡，影响分流和域名隐私。
3. 对比直接查询和系统查询，再验证普通外部域名以及代理分流行为。测试失败请暂停。手动模式关闭或重启 TUN 前先暂停接管，避免网卡重建导致原 GUID 无法恢复。暂停后刷新网卡并重新选择。

## Windows 网卡已拔出

从 v0.1.2 开始，恢复时若隐藏网卡列表中也找不到原物理设备，后台会按保存的 GUID 检查 TCP/IP 和 TCP/IPv6 的接口注册表项。只有静态 NameServer 仍恰好是对应的回环地址时，才会清除自动获取模式下的覆盖或写回备份的静态地址。已删除的接口项不会重建，外部地址不会被覆盖。设备在恢复途中重新出现或写入验证失败时，后台会保留日志供重试。

外部程序写入的 Hosts 记录可能优先于 Profile。运行中的智能网卡切换不会修改 Hosts。若重新启用时遇到告警，先备份该文件，核对新增记录和 Profile，再处理冲突。仅空行或 CRLF、LF 的差异可直接重新启用。
