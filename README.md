<img src="assets/hosts-manager.png" width="80" alt="Hosts Manager">

# Hosts Manager

Rust + GPUI Kit 桌面预览版。首次打开只读显示「系统 Hosts」。确认接管后，程序导入有效的自定义记录，备份原文件与网卡设置，运行回环 DNS 服务，并将系统 hosts 重置为界面显示的基础模板。不同系统和发行版的原厂文件会有差异，模板不能重建历史原文。撤销接管才会恢复备份原文。

**建议先用沙箱。** 真实模式尚未在三平台实机验收。程序未安装开机服务，Windows 和 macOS 的网卡设置可能跨重启保留。关机、注销或卸载前请先暂停，断电后按[网络恢复说明](docs/network-recovery.md)检查并恢复。应用会影响本机所有使用系统解析器的用户。请勿在关键网络、受管设备或有其他工具持续改写 hosts 的机器上试用真实接管。

![桌面实测](docs/ui/preview.png)

## 检查和安装更新

[下载最新稳定版](https://github.com/lihongjie0209/hosts-manager/releases/latest)。v0.1.0 需要手动升级一次。从 v0.1.1 起，打开「设置」即可检查更新。主程序默认在启动后及每 24 小时检查一次，可关闭。独立窗口和沙箱仅手动检查，沙箱禁止安装。

确认后程序从本项目 GitHub Releases 下载对应平台的压缩包和 `SHA256SUMS.txt`，校验后仅替换当前可执行文件。安装目录必须可写。旧版备份名称带有版本号和 `.previous`。如需回退，完全退出后用备份覆盖同目录中的主程序。清单与压缩包来自同一仓库，校验可发现传输损坏，不能代替独立的代码签名。

更新不会强制退出或修改 DNS。保存工作后从托盘完全退出并重新打开，确保后台也切换到新版本。没有托盘时可在关闭窗口后运行 `hosts-manager shutdown`。完全退出会恢复网卡 DNS，重开后请按需启用。当前进程、登录启动项和用户配置各自独立，只有原路径注册的启动项会直接使用更新后的程序。

## 本版操作

点选规则在右侧编辑，左侧按配置和规则类型筛选。Ctrl+F 搜索，Ctrl+N 新增，Ctrl+S 保存，Esc 返回。查询日志支持固定查看一条请求的详情，点击「定位规则」或「创建规则」可回到对应配置。网卡、全局上游和撤销接管都在顶部「网络」里。

![查询详情](docs/ui/query-log.png)

「新增规则」支持固定 IP 和一个或多个上游 DNS。两种规则共用列表、启停、搜索和试算。批量编辑示例中，内网子域用指定 DNS，单独覆盖的域名直接返回固定 IP。

```text
dns://10.0.0.1,dns://10.0.0.2 *.corp.test
192.0.2.10 api.corp.test
```

先匹配精确域名，再匹配最长通配后缀。一个域名模式可以对应多个 IP 或一组 DNS，二者互斥。通配不包含裸域。指定上游连接失败、超时或 SERVFAIL 时在组内按顺序尝试，不回退到默认 DNS。NXDOMAIN 作为有效应答直接返回。未命中的查询依次使用 Profile、全局、网卡自动上游中第一个非空列表。系统文件只导入 IP 映射。

![单条 DNS 规则](docs/ui/dns-rule.png)

用 `hosts-manager --skill` 查看 [Agent CLI](docs/cli.md)，以 `--json status` 核对生效上游，以 `--show-logs` 打开日志窗口。`--window` 只打开管理窗口，不创建第二个托盘或重复发送网络通知。窗口可修改当前配置，关闭窗口不会停止后台。

## 开始试用

Windows 解压后双击 `sandbox.cmd`。Linux 预览包解压后运行 `./sandbox.sh`。也可以直接执行以下命令，Windows 将程序名替换为 `.\hosts-manager.exe`。

```sh
./hosts-manager --sandbox ./demo
./hosts-manager --sandbox ./demo status
./hosts-manager --sandbox ./demo shutdown
```

沙箱在指定目录生成样例 hosts，也可预先放入同名 UTF-8 文本。请使用独立目录。它运行真实的 UDP/TCP 解析服务，使用 127.0.0.1 随机高端口，不修改系统 hosts 或网卡。默认无上游，未命中返回 SERVFAIL。手动配置上游后，未命中的请求会发往该地址。命令行与界面请使用同一个目录。关闭窗口会保留后台进程，结束试用可运行上面的 shutdown 命令。

1. 核对默认 Profile、重复项、异常行和原文件。点击「接管并启用」，检查替换内容后确认。取消不会改动文件。
2. 新建「开发」Profile，填写如下两条规则并保存。仅选中配置可查看内容，点击切换后生效。

   ```text
   192.0.2.20 *.lab.test   # 子域名
   127.0.0.1 api.lab.test  # 精确覆盖
   ```

3. 搜索框输入 `a.b.lab.test` 可试算通配结果，裸域 `lab.test` 不匹配。当前 Profile 只配置 A 时，查询同名 AAAA、HTTPS 等返回空答案。用 `!` 前缀暂停单条规则。独立上游留空继承全局，全局留空在真实模式下使用启用时捕获的网络上游。
4. 在全局上游页或 status 输出中查看端口。例如 `dig @127.0.0.1 -p 端口 api.lab.test A`，也可追加 `+tcp`。试算只检查规则，dig 直接验证 DNS 服务。
5. 暂停会恢复网卡 DNS 并保留 hosts 基线。撤销接管恢复接管前原文，编辑后的配置随日志存入状态目录的 archive 文件。再次接管从当前文件重新导入。如需复用先导出 JSON，重新接管后再导入。

## 全局网卡接管

左侧「网卡接管」在首次接管前就可使用，也可以先暂停全局开关再修改。保存只更新选择，下次开启时应用。已开启时设置页只读。所有 Profile 共用同一份选择，切换或导入 Profile 不会改动网卡范围。

- **智能选择（默认）** 在刷新列表及每次启用时识别有 IPv4 或 IPv6 默认路由的活动物理网卡。Windows 还会识别唯一的 Mihomo 虚拟网卡，要求网卡 DNS 位于 198.18.0.0/15 且两次随机探测返回不同的 Fake-IP。如果 Windows 已清空该隧道的临时 DNS，则只对已识别的 /30 隧道验证另一端地址，原始还原快照保持不变。验证成功时同时接管它，以该卡的真实 DNS 设置作为唯一自动上游。全局和系统 Profile 留空即继承，显式配置仍优先。其他虚拟接口和无法可靠恢复的网卡会排除。没有符合条件的网卡时禁止启用。
- **手动选择** 可以指定一张或多张可用网卡。刷新后保留原有勾选。已选网卡掉线或变为不可用时，需重新核对列表，程序不会自行扩大接管范围。沙箱提供模拟以太网、Wi-Fi、虚拟以太网和不可选的 VPN。
- 每张目标网卡单独备份。部分写入失败时，程序按相反顺序尝试恢复所有已经开始修改的网卡。未启用自动 Mihomo 兼容时，自动上游按目标网卡枚举顺序合并去重，未选中网卡的 DNS 不进入该列表。手动指定全局或 Profile 上游仍然优先。
- 未选网卡保留原 DNS，部分查询可能绕过本地规则。Windows 智能模式每两秒检查网卡变化，连续两次一致后重新枚举并校验，切换可能需要数秒到数十秒。隧道移除后回到物理网卡自动上游。隧道仍在但探测异常时保留原上游并提示，避免将查询转发到其他 DNS。手动模式和其他平台切换网络时请暂停、刷新并重新开启。升级前请先用原版本 shutdown，避免旧后台与新版界面不兼容。

以下示例使用沙箱。真实网卡的 ID 见 status 输出中的 adapters。targets 表示已启用的范围或下一次启用的预计范围。

```sh
./hosts-manager --sandbox ./demo status
./hosts-manager --sandbox ./demo adapters manual wifi virtual
./hosts-manager --sandbox ./demo adapters smart
```

## 托盘、登录自启与查询日志

设置页保存后生效。托盘默认开启，关闭窗口后可从托盘重新打开，或切换已经接管的 DNS。托盘完全退出会暂停接管并停止后台，保留导入的配置。关闭托盘或系统不提供托盘时，关闭窗口仍会保留独立的 DNS 进程，可用 shutdown 停止。Linux 托盘需要支持 StatusNotifierItem 的桌面环境。

登录自启默认关闭，仅启动当前用户的应用，开启托盘时以后台方式进入。不会替用户确认接管。移动程序前先取消自启，在新位置重新设置。

系统日志单独保存在用户数据目录的 system-events.json，沙箱使用 sandbox-events.json，最近 500 条。该文件可能包含网卡名称、地址和故障原因。应用打开时可查看切换事件，系统通知依赖托盘和操作系统权限。

查询日志默认关闭。点击记录可查看命中来源、实际解析地址、总耗时和每次 UDP/TCP 请求的耗时与错误。每条保留最多 48 次尝试，超出标示省略数量并保留最终结果。开启后在内存中保留最近 500 条请求，关闭或清空时删除记录。状态栏按约两秒的间隔显示客户端 DNS 请求速率及收发数据量，不含上游流量和内部自检，悬停可查看累计数据。

## 真实模式与兼容范围

不带参数启动桌面端。第一次接管需要授权。Linux 使用 pkexec，macOS 使用 osascript，Windows 使用 UAC。仅从可信且不会被其他用户替换的位置运行。勿以管理员权限启动整个 GUI。只读查看可用 `status`。已有接管记录而服务离线时，打开应用可能要求授权以恢复 DNS。

| 平台 | 实现与范围 |
| --- | --- |
| Windows x64 | PowerShell NetTCPIP 和 DnsClient，按网卡 GUID 接管，支持多条默认路由，可手选具备可恢复配置的虚拟网卡。NRPT 策略仍会阻止接管。WSL 内的 Linux 程序管理不了 Windows 网卡，请在 Windows 运行 exe |
| Linux x64 | X11 或 XWayland、Vulkan、中文字体、NetworkManager 和 polkit，按活动连接 UUID 选择物理以太网或 Wi-Fi。使用临时 DNS 设置，重连后需检查并重新启用 |
| macOS ARM64 | networksetup、scutil 和 netstat，按设备识别网络服务，支持手选可恢复的桥接、VLAN 或聚合接口。分域解析或未知隧道 DNS 会阻止接管。当前仅交叉检查 Rust 代码，尚未在 Mac 构建运行或签名公证 |

真实启用要求本机 127.0.0.1 和 ::1 的 UDP/TCP 53 均可用，上游能回答根域 NS 查询。网卡切换后验证系统解析器能解析随机测试名。切换配置时热更新并尽力刷新系统缓存，应用自己的缓存、DoH 或容器独立解析可能绕过本服务。不支持自动接管任意 VPN。连接其他 VPN 前先暂停。

后台和守护进程独立于桌面窗口。当前版本由同一个按需提权的后台进程处理 DNS 与系统操作，尚未拆成低权限 DNS 和最小特权助手。控制通道仅监听本机，使用随机凭证和消息认证，首次回连依赖本机环境，尚未完成系统级对端身份与权限审计。状态文件包含域名和原文，避免共享。Unix 保留普通属主、组和权限，未验证特殊 ACL、扩展属性和安全标签。仅支持 2 MiB 以内 UTF-8 常规 hosts 文件。遇到外部修改不会强制覆盖。尚无安装器。登录自启不会自动恢复原有启用状态。

## CLI 和开发

```sh
hosts-manager [--sandbox DIR] status
hosts-manager [--sandbox DIR] logging on|off
hosts-manager [--sandbox DIR] logs
hosts-manager [--sandbox DIR] clear-logs
hosts-manager [--sandbox DIR] adapters smart
hosts-manager [--sandbox DIR] adapters manual ID [ID ...]
hosts-manager [--sandbox DIR] takeover --confirm
hosts-manager [--sandbox DIR] disable
hosts-manager [--sandbox DIR] enable
hosts-manager [--sandbox DIR] export > profiles.json
hosts-manager [--sandbox DIR] import profiles.json
hosts-manager [--sandbox DIR] undo --confirm
hosts-manager [--sandbox DIR] shutdown
hosts-manager [--sandbox DIR] recover
```

import 替换整组配置，包含当前激活的 Profile。导入文件使用 UTF-8。旧版 Windows PowerShell 捕获 JSON 前设定 `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)`，导出可在 cmd.exe 中执行重定向以避免自动转为 UTF-16。shutdown 暂停并停止后台，recover 只在后台已退出时使用，真实模式需管理员权限。

Rust 版本见 rust-toolchain.toml。各平台依赖与构建步骤见 [GitHub Actions](.github/workflows/desktop.yml)。本项目是单个 Cargo 包，模块按职责拆分。src/manager.rs 管理桌面与 CLI，service.rs 实现接管事务，files.rs 处理文件，platform 负责网卡，ipc.rs 处理进程通信，dns.rs 和 rules.rs 负责解析。

```sh
cargo run --locked -- --sandbox ./demo
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

仅构建 CLI 可加 `--no-default-features`。沙箱测试使用临时目录和回环高端口，不执行网卡写入。WSL 交叉构建 Windows 可使用 scripts/build-windows-wsl.sh 编译并嵌入着色器。Linux 在 WSL 中实测，Windows 原生运行单测和沙箱 CLI。macOS 在 Linux 运行 GPUI 的着色器拼接代码后对 aarch64-apple-darwin 执行 cargo check，未完成 Metal 运行验证。

[架构设计目标](docs/architecture.md) · [界面标准](docs/ui.md) · [独立 UI 审计及截图](docs/ui-audit.md) · [应急恢复](docs/network-recovery.md)
