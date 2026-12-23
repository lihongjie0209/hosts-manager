# Hosts Manager CLI

运行 `hosts-manager --skill` 查看完整用法，`--help` 查看命令列表。以下命令在同一台机器、同一用户下使用桌面端的服务与校验规则。

```text
hosts-manager [--sandbox DIR] [--json] [--if-revision REV] COMMAND

--background | --show-logs     桌面构建可后台启动或直接查看日志，不与 --json 组合
status                         当前接管状态、配置版本、监听、网卡、上游与统计
hosts original                 原始 Hosts、基础模板及导入问题
adapters list | adapters refresh
adapters smart | adapters manual ID [ID ...]
takeover --confirm | enable | disable | undo --confirm
profile list | profile show NAME | profile create NAME
profile rename NAME NEW_NAME | profile use NAME | profile delete NAME --confirm
rule list NAME [FILTER]
rule add NAME DOMAIN TARGET [COMMENT]
rule set NAME INDEX DOMAIN TARGET [COMMENT]
rule enable NAME INDEX | rule disable NAME INDEX | rule delete NAME INDEX --confirm
lookup NAME DOMAIN             仅本地试算，不发起查询
upstream get | upstream set global ADDRESS [ADDRESS ...] | upstream clear global
upstream set profile NAME ADDRESS [ADDRESS ...] | upstream clear profile NAME
settings get | settings set tray|autostart|logging|auto-update on|off
--version                      当前程序版本
update check                   查询 GitHub 最新稳定版，不启动 DNS 后台
update install --confirm       校验、备份并原位安装新版，沙箱禁用
logging on|off | logs | clear-logs | system-logs | clear-system-logs
export | import FILE           整组 Profile 及全局上游的 JSON 导出、替换
shutdown | recover             暂停并停止后台、离线恢复
```

NAME 使用配置原名，带空格时加引号。INDEX 从 1 开始，以 rule list 返回的 index 为准。TARGET 为固定 IP 或以逗号分隔的 dns:// 地址。ADDRESS 为 IP 或 IP:端口，IPv6 带端口时用 [IPv6]:端口。端口默认为 53。

更新命令不使用配置版本号。JSON 结果提供 current、latest、available、installed、restart_required 和 backup。只有发现更高版本且确认安装时才下载。安装后需完全退出再重新打开以切换后台，命令不会自行更改当前 DNS。自动检查开关仅控制主桌面和托盘定时检查。

## 操作示例

先在独立沙箱练习。每次都传同一目录。省略 --sandbox 会使用真实系统，首次接管会替换 Hosts 和网卡 DNS，并可能要求管理员授权。

```sh
hosts-manager --sandbox demo --json status
hosts-manager --sandbox demo hosts original
hosts-manager --sandbox demo adapters list
hosts-manager --sandbox demo adapters manual ethernet wifi
hosts-manager --sandbox demo takeover --confirm
hosts-manager --sandbox demo profile create dev
hosts-manager --sandbox demo rule add dev '*.lab.test' dns://192.0.2.1,dns://192.0.2.2 '开发网'
hosts-manager --sandbox demo rule add dev api.lab.test 192.0.2.10
hosts-manager --sandbox demo lookup dev api.lab.test
hosts-manager --sandbox demo lookup dev other.lab.test
hosts-manager --sandbox demo profile use dev
hosts-manager --sandbox demo rule list dev
hosts-manager --sandbox demo disable
hosts-manager --sandbox demo adapters smart
hosts-manager --sandbox demo enable
hosts-manager --sandbox demo undo --confirm
hosts-manager --sandbox demo shutdown
```

## Agent 调用约定

- 加 --json 后，成功时 stdout 只有一个 {"ok":true,"result":...} 对象，失败时输出 {"ok":false,"error":"..."} 并返回非零退出码。默认输出保留原有裸 JSON，export 直接输出可导入的配置。导出到文件时请保留 UTF-8。
- 先读 status。使用 rule list 或 profile list 返回的 revision 字符串执行 `hosts-manager --sandbox demo --json --if-revision REV rule disable dev 2`。版本过期时重新读取并核对，避免按过期编号编辑规则。revision 表示已接管的配置版本，不涵盖登录项、托盘设置和日志。写入后重新检查状态。请求超时时先核实结果，不要直接重放。
- 先核对 hosts original 与 adapters list 的 targets。网卡策略为全局配置，修改前先 disable。接管后才能保存 Profile 和规则。disable 恢复网卡 DNS 并保留 Hosts 基线，undo --confirm 恢复原文。删除 Profile 前先切换到其他配置，系统 Profile 不可删除。
- 域名精确优先，随后选最长通配后缀。指定域名上游失败时不会改走默认池。未命中时按 Profile、全局、自动网卡上游依次继承。两级留空才使用自动上游。status 的 defaults.source 为 profile、global 或 automatic。defaults.upstreams 是生效上游列表。proxy 表示已识别的 Mihomo 自动端点，issue 为最近的切换故障。Windows 智能模式识别 Fake-IP 后会单独使用代理作为自动上游，隧道离开后回到物理网络。日志可能包含敏感域名和网卡信息。
- settings set tray 控制桌面托盘。登录自启需要带桌面的构建并使用真实环境；沙箱不会写入系统启动项。查询日志默认关闭，关闭后清空内存记录。system-logs 可在后台退出后读取。recover 仅在后台停止后使用，真实环境需管理员权限。
