<div align="center">

<img src="docs/screenshot.png" alt="Keil5 Toolbox" width="640">

<h1>Keil5 Toolbox</h1>

<p>Keil µVision 5 界面本地化与 STM32 工具链自动化，单个 Windows 可执行文件。</p>

<p>
<a href="https://github.com/HMJLT/keil5-toolbox/releases/latest"><img src="https://img.shields.io/badge/release-v2.3.0-0A84FF?style=flat-square" alt="Release"></a>
<img src="https://img.shields.io/github/downloads/HMJLT/keil5-toolbox/total?style=flat-square&label=downloads" alt="Downloads">
<img src="https://img.shields.io/badge/Rust-2021-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
<img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows">
<img src="https://img.shields.io/badge/MCP-20%20tools-6E56CF?style=flat-square" alt="MCP">
<img src="https://img.shields.io/badge/deps-0%20crates-2F9E44?style=flat-square" alt="Dependencies">
<img src="https://img.shields.io/badge/license-MIT-2F9E44?style=flat-square" alt="License">
</p>

[在线主页](https://hmjlt.github.io/keil5-toolbox/) · [下载](https://github.com/HMJLT/keil5-toolbox/releases/latest) · [工具参考](#mcp-工具参考) · [实现说明](#实现说明)

</div>

---

## 概述

Keil5 Toolbox 处理 µVision 5 工程开发中的两项独立需求：

1. **界面本地化** —— 将 `UV4.exe` 内的菜单、右键菜单、对话框与字符串表替换为中文，采用等长字节覆盖，不修改 PE 结构，可完整还原。
2. **工具链自动化** —— 以 [Model Context Protocol](https://modelcontextprotocol.io/) 服务形式暴露 27 个工具，覆盖工程解析、源码写入、增量/全量编译、完整诊断回传、烧录、无头调试与静态复查，并输出 Flash/RAM 占用、模块依赖、链接映射与请求日志。项目路径仅由调用方在 `project` 参数中给出，服务端不读环境变量、不自动搜索；源码改动前写入 `.keil-mcp-backups`，可在需要时逐文件回退。

程序为单文件 Rust 实现，无第三方 crate、无运行时依赖，不释放脚本或子进程解释器。

**已核验数据**：汉化命中 3,092 条资源字符串（菜单 40/40、对话框 241/246、字符串表 259/259）；`verify` 逐字节比对结果为槽位外改动 0 字节，目标文件长度 12,765,464 字节保持不变；产物 781,824 字节。

---

## 能力

### 界面本地化

| 项目 | 说明 |
| --- | --- |
| 覆盖范围 | 菜单（`RT_MENU`，含编辑器与工程树的右键菜单）、对话框（`RT_DIALOG`/`DLGTEMPLATEEX`）、字符串表（`RT_STRING`），共 246 个对话框 |
| 写入方式 | 等长字节覆盖，不重排资源、不修改节表、不影响签名段 |
| 编码处理 | 控件与标题分流写入，见[实现说明](#编码分流) |
| 可逆性 | 改前生成 `UV4.exe.keilcn-bak` 与 SHA-256；一键还原 |
| 校验 | `keil5-toolbox verify` 输出逐字节差异报告 |
| 授权影响 | 不修改启动路径、快捷方式与注册表，Community 授权校验正常通过 |

菜单块的结构化解析在 MFC 变体上不可靠（popup 项可能附带 ID，版本与前导字段长度不一致），因此改为块内全文扫描：以 NUL 结尾、字符集受限（可打印 ASCII / Latin-1 / Tab）、长度 ≥3 的串一律纳入候选，交由词典匹配决定是否替换。

### 设置面板

程序内提供独立设置页，配置写入 `%ProgramData%\Keil5Toolbox\config.json`（不可写时回退 `%LOCALAPPDATA%\Keil5Toolbox\config.json`）：

| 项目 | 说明 |
| --- | --- |
| 开机自启动 | 写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，值名 `Keil5Toolbox` |
| 关闭窗口时最小化 | 关闭按钮不退出进程，保留后台 MCP 服务 |
| MCP 服务器随工具启动 | 勾选后启动即拉起本地 HTTP 服务 |
| 监听地址与端口 | GUI 内直接编辑，默认 `127.0.0.1:8787`，端口改动即时落盘 |

配置项仅包含目标路径、MCP 监听参数、开机自启动与窗口行为；程序不联网、无遥测、无账号与设备标识。使用量由 Shields.io 汇总 GitHub Release 的下载计数展示。

### 工程分析

| 功能 | 输出 |
| --- | --- |
| 内存余量 | 读取 `IRAM`/`IROM` 计算芯片容量，与链接结果比对给出百分比 |
| 模块依赖 | 扫描 `#include` 生成引用图，标记循环依赖、孤立头文件与引用后找不到的头文件 |
| 链接映射 | 解析 armlink map 双表结构，输出模块级 Code/RO/RW/ZI 排行 |
| 编译审查 | 错误与警告分别按类型、文件聚合，标出首条错误与收敛优先级 |
| 静态复查 | 按规则扫描源码，报告越界拷贝、条件赋值、中断内阻塞调用、动态内存、头文件保护缺失、遗留标记 |

静态复查输出报告，不直接改源码；需要修复时由 AI 调用 `keil_write` / `keil_edit` 写入，改动前自动备份。

### 工程接管与写入

| 项目 | 说明 |
| --- | --- |
| 项目来源 | 每次请求在 `project` 参数中给出 `.uvprojx` 绝对路径；不接受环境变量与自动搜索 |
| 新建源码 | `keil_write` 创建或覆盖整文件，保留原编码与换行；新文件默认 UTF-8 BOM + CRLF |
| 局部修改 | `keil_edit` 按行区间替换，适合小改动与补丁式修复 |
| 模块骨架 | `keil_scaffold` 生成带文件头注释、头文件保护与初始化函数的 `.c/.h` 对 |
| 工程登记 | 新文件可自动写入 `.uvprojx` 分组（`FileType` 按扩展名判定），无需手工在 IDE 添加 |
| 备份 | 所有写入与工程文件修改先存 `.keil-mcp-backups`，命名含进程号与纳秒时间戳 |
| 并发保护 | 写入期间复核文件未被外部修改，发现变化即放弃替换 |
| 诊断回传 | `keil_build` / `keil_errors` 完整返回全部错误与警告，不做条数截断 |
| 请求日志 | 每次工具调用追加到 `%ProgramData%\Keil5Toolbox\mcp.log`，`keil_requests` 可检索 |

### MCP 接口

两种承载方式，同一套工具集。

**stdio**（客户端自行拉起进程）：

```json
{
  "mcpServers": {
    "keil": {
      "command": "C:\\path\\to\\Keil5Toolbox.exe",
      "args": ["mcp"]
    }
  }
}
```

工程不写入客户端配置。每次工具调用在 `arguments.project` 中给出 `.uvprojx` 路径，例如：

```json
{"name":"keil_build","arguments":{"project":"E:\\project\\MDK-ARM\\app.uvprojx"}}
```

**HTTP**（工具常驻，端口可在设置页修改）：

```
keil5-toolbox mcp --http --port 8787
```

```
GET  http://127.0.0.1:8787/       运行状态
POST http://127.0.0.1:8787/mcp    JSON-RPC 端点
```

接入后可按任务粒度下达指令，例如：

> 编译当前工程，按文件归类错误；读取报错行及其上下文，给出修改方案；改完重新编译，通过后再烧录。

---

## 快速开始

1. 从 [Releases](https://github.com/HMJLT/keil5-toolbox/releases/latest) 获取 `Keil5Toolbox.exe`，直接运行（无需安装）。
2. 点击「开始汉化」：自动定位 `UV4.exe`、备份并写入；点击「还原英文原版」可回退。
3. 需要 AI 接入时进入「设置」，打开 MCP 服务器开关并确认端口，再按上节配置客户端。
4. 如需高 DPI 环境下的菜单残影修复，点击「开启 DPI 兼容」。

命令行接口：

```
keil5-toolbox                          图形界面
keil5-toolbox mcp [--http] [--port N]  MCP 服务（stdio 或 HTTP）
keil5-toolbox apply | revert           应用 / 还原汉化
keil5-toolbox status | verify          状态 / 逐字节校验
keil5-toolbox list | export            列出可替换字符串 / 导出对照表
keil5-toolbox dpi on | off | status    DPI 兼容开关
keil5-toolbox check                    自检
```

---

## MCP 工具参考

### 工程 · PROJECT

| 工具 | 说明 |
| --- | --- |
| `keil_doctor` | 环境自检：UV4 可执行文件、配置路径、当前工具数量 |
| `keil_discover` | 在指定目录内递归定位 `.uvprojx`（仅显式目录，不参与默认工程选择） |
| `keil_project` | 解析器件型号、Pack、分组与文件树 |

### 编译 · BUILD

| 工具 | 说明 |
| --- | --- |
| `keil_build` | 增量编译（`UV4 -b`），完整返回全部错误与警告 |
| `keil_rebuild` | 全量重编（`-r`） |
| `keil_clean` | 清理产物（`-c`） |
| `keil_errors` | 逐条解析 armclang 与链接器诊断，不截断 |
| `keil_explain` | 错误码说明与修复建议 |

### 源码 · SOURCE

| 工具 | 说明 |
| --- | --- |
| `keil_sread` | 按区间读取源码，带行号；相对路径按 `project` 解析 |
| `keil_ssearch` | 工程全文检索 |
| `keil_write` | 整文件创建或覆盖，保留编码与换行，自动备份，可登记进 `.uvprojx` |
| `keil_edit` | 行区间替换，自动备份，保留原编码 |
| `keil_scaffold` | 生成带注释的模块骨架（`.c/.h`），可登记进工程 |
| `keil_requests` | 读取 MCP 请求日志（时间、工具、成败、耗时、返回大小、关键参数） |

### 烧录与调试 · FLASH & DEBUG

| 工具 | 说明 |
| --- | --- |
| `keil_flash` | 烧录，需显式 `confirm: true` |
| `keil_debug` | 无头调试：断点、运行、变量打印 |
| `keil_open` | 以 GUI 打开工程 |
| `keil_last_log` | 读取最近一次构建日志 |

### 分析 · ANALYZE

| 工具 | 说明 |
| --- | --- |
| `keil_inventory` | 按分组 / 类型 / 目录分类统计，输出最大文件清单 |
| `keil_memory` | 计算 Flash 与 RAM 占用、余量与百分比 |
| `keil_modules` | 生成 `#include` 依赖图，标记循环依赖与孤立头文件 |
| `keil_map` | 解析链接 map，输出模块级段占用排行 |
| `keil_audit` | 按错误 / 警告类型与文件聚合，给出首条错误与收敛优先级 |
| `keil_review` | 只读静态复查：越界拷贝、条件赋值、中断内阻塞调用、动态内存、头文件保护、遗留标记 |

---

## 实现说明

### 编码分流

µVision 为 MFC 程序，同一对话框内存在两套互斥的文本解码路径，方向写反会导致该类文本显示为 `?`：

| 位置 | 运行时解码 | 写入格式 |
| --- | --- | --- |
| 控件文字、菜单项、字符串表 | CP1252 | 汉字按「目标字符的 CP1252 编码」拆为 UTF-16 低字节序列，例如 `d7 00 d4 00` |
| 对话框标题 | 系统 ANSI（CP936） | 标准 UTF-16 中文 |

例外为 `Options for Target` 的十个页签：本质是 `SysTabControl32` 子项而非标题，按 CP1252 处理，在实现中以对话框 ID 白名单单独声明。

### 去重策略

同名译文默认全局唯一化，避免多语言块互相覆盖。菜单项例外：同一英文键在不同菜单块内重复出现时各自独立翻译，仅在块内去重——否则第二处及以后会被退回英文，表现为「右键菜单仍夹着英文」。

### 可逆性与校验

- 写入前备份原文件与 SHA-256 摘要，还原时校验摘要一致。
- `verify` 以原文件为基准逐字节比对，输出「槽位外改动字节数」；当前结果为 0。
- 仅修改 `UV4.exe` 本体，不触碰注册表、快捷方式、环境变量。

### 依赖

无第三方 crate。所需能力均为自实现：JSON 序列化、SHA-256、PE 头与资源目录遍历、`DLGTEMPLATEEX` 读写、`.uvprojx` 容错解析（兼容旧版本写出的不配对标签）、armlink map 双表解析、HTTP/1.1 最小服务端、WinHTTP 上报。

---

## 架构

```
Keil5Toolbox.exe
├── GUI                 Win32 自绘窗口，DPI 感知，主页 + 设置页
├── 本地化引擎
│   ├── pe.rs           PE 头、节表、资源目录
│   ├── res.rs          RT_DIALOG / RT_MENU / RT_STRING 编解码
│   ├── gbk.rs          CP1252 走私与 CP936 标题双通道
│   ├── patch.rs        等长覆盖、备份、还原、校验
│   └── dict/           内嵌中英对照字典（编译期 include_str!）
├── MCP 服务
│   ├── mcp.rs          JSON-RPC、uvprojx 解析、构建日志解析、27 个工具
│   ├── httpsrv.rs      std::net 手写 HTTP/1.1，POST /mcp
│   ├── source_write.rs 整文件写入 / 行级替换 / 模块骨架 / uvprojx 登记
│   ├── audit.rs        MCP 请求日志（mcp.log）与检索
│   └── flow.rs         inventory / memory / modules / map / audit / review
└── 运行支撑
    └── config.rs       %ProgramData% 配置读写
```

---

## 构建

要求 Rust 1.70 或更高版本，无网络依赖：

```bash
cargo build --release
# 产物：target/release/keil5-toolbox.exe
```

---

## 验证记录

- 环境：Windows 11，Keil MDK 5.38a，缩放 150%（DPI 144）
- 汉化：3,092 条字符串命中，菜单 40/40，246 个对话框，`verify` 槽位外改动 0 字节
- 界面：应用后启动 UV4，窗口标题正常，未出现 `The top level menu already exists`，顶层菜单与右键菜单均为中文
- MCP：`GET /` 返回 200；`POST /mcp` 的 `tools/list` 返回 24 个工具；端口改至 9090 后服务随之迁移
- 闭环：`keil_scaffold` 建模块并登记进分组 → `keil_write` 写实现 → `keil_build` 返回全部诊断 → `keil_edit` 修复 → 重新编译 → `keil_flash` 烧录；`keil_requests` 可回放每次调用
- 写入：60 条合成错误全部回传（旧版截断 50 条）；文件与 `.uvprojx` 修改均生成 `.keil-mcp-backups` 备份
- 工具链：对真实 RoboMaster 工程执行编译、烧录与调试；`keil_memory` 输出 Flash 89.4 KB / 1.00 MB、RAM 58.1 KB / 192 KB，与 Keil 构建输出一致
- 产物：781,824 字节，SHA-256 `2DE925773005313B86ABD079AA528ECEF8BE820B7AA9702109BFE61011D694BE`

---

## 与上游的关系

MCP 层二次开发自 [ZMC1011/dsh-keil-mcp](https://github.com/ZMC1011/dsh-keil-mcp)（MIT，Copyright © 2026 ZMC1011）。差异：

- 以 Rust 重写并静态编入本程序，不依赖 Python 与 pyOCD
- 移除 12 个基于 pyOCD 的 `probe_*` 工具（与 UV4 争用调试端口）
- 补充 armclang `error: #20:`、链接器 `L6218E` 等诊断格式
- 修正上游对 `12 Warning(s)` 尾部空格的计数偏差
- 新增 5 个分析类工具

## 工作流 · WORKFLOW

| 工具 | 说明 |
| --- | --- |
| `keil_project_init` | 把完整 Keil 模板复制到新目录，保留相对布局，返回新 `.uvprojx` 路径 |
| `keil_serial_read` | 读取 Windows COM 原始字节（8N1），输出 Base64 或 UTF-8，单次最多 64 KiB |
| `keil_pid_analyze` | 从单次阶跃 CSV（`time_s,setpoint,measurement`）计算超调、平均误差、终值误差与 2% 整定时间 |

`keil_debug` 改为使用目标自身配置的 Debug Initialization File 启动会话；需要脚本输出时，由 INI 写日志文件，调用时用 `debug_log` 指定该路径（须为尚不存在的绝对路径），工具读取后原样返回。

## 许可

[MIT](LICENSE) © 2026 HUMU
