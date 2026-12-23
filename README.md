# Hosts Manager

Rust + GPUI Kit 桌面预览版。首次打开只读显示「系统 Hosts」。确认接管后，程序导入有效的自定义记录，备份原文件与网卡设置，运行回环 DNS 服务，并将系统 hosts 重置为界面显示的基础模板。不同系统和发行版的原厂文件会有差异，模板不能重建历史原文。撤销接管才会恢复备份原文。

**建议先用沙箱。** 真实模式尚未在三平台实机验收。程序未安装开机服务，Windows 和 macOS 的网卡设置可能跨重启保留。关机、注销或卸载前请先暂停，断电后按[网络恢复说明](docs/network-recovery.md)检查并恢复。应用会影响本机所有使用系统解析器的用户。请勿在关键网络、受管设备或有其他工具持续改写 hosts 的机器上试用真实接管。

![桌面实测](docs/ui/preview.png)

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

## 真实模式与兼容范围

不带参数启动桌面端。第一次接管需要授权。Linux 使用 pkexec，macOS 使用 osascript，Windows 使用 UAC。仅从可信且不会被其他用户替换的位置运行。勿以管理员权限启动整个 GUI。只读查看可用 `status`。已有接管记录而服务离线时，打开应用可能要求授权以恢复 DNS。

| 平台 | 实现与范围 |
| --- | --- |
| Windows x64 | PowerShell NetTCPIP 和 DnsClient，单一默认物理网卡。多个默认路由、其他活动 DNS 网卡或 NRPT 策略会阻止接管。WSL 内的 Linux 程序管理不了 Windows 网卡，请在 Windows 运行 exe |
| Linux x64 | X11 或 XWayland、Vulkan、中文字体、NetworkManager 和 polkit，支持单一以太网或 Wi-Fi 连接。使用临时 DNS 设置，重连后需检查并重新启用 |
| macOS ARM64 | networksetup、scutil 和 route，要求唯一网络服务、IPv4 默认路由。当前仅交叉检查 Rust 代码，尚未在 Mac 构建运行或签名公证 |

真实启用要求本机 127.0.0.1 和 ::1 的 UDP/TCP 53 均可用，上游能回答根域 NS 查询。网卡切换后验证系统解析器能解析随机测试名。切换配置时热更新并尽力刷新系统缓存，应用自己的缓存、DoH 或容器独立解析可能绕过本服务。开关不会自动跟踪所有网络变化。切换网络或连接 VPN 前先暂停。

后台和守护进程独立于桌面窗口。当前版本由同一个按需提权的后台进程处理 DNS 与系统操作，尚未拆成低权限 DNS 和最小特权助手。控制通道仅监听本机，使用随机凭证和消息认证，首次回连依赖本机环境，尚未完成系统级对端身份与权限审计。状态文件包含域名和原文，避免共享。Unix 保留普通属主、组和权限，未验证特殊 ACL、扩展属性和安全标签。仅支持 2 MiB 以内 UTF-8 常规 hosts 文件。遇到外部修改不会强制覆盖。无托盘、安装器、开机自启、自动恢复原有启用状态或完整的多网卡支持。

## CLI 和开发

```sh
hosts-manager [--sandbox DIR] status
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

仅构建 CLI 可加 `--no-default-features`。本地测试使用临时目录和回环高端口，不执行网卡写入。Linux 在 WSL 中实测，Windows 原生运行单测和沙箱 CLI。macOS 在 Linux 运行 GPUI 的着色器拼接代码后对 aarch64-apple-darwin 执行 cargo check，未完成 Metal 运行验证。

[架构设计目标](docs/architecture.md) · [界面标准](docs/ui.md) · [独立 UI 审计及截图](docs/ui-audit.md) · [应急恢复](docs/network-recovery.md)
