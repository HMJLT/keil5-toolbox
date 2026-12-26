<div align="center">

<img src="docs/screenshot.png" alt="Keil5 Toolbox" width="640">

<h1>Keil5 Toolbox</h1>

<p>Keil µVision 5 界面本地化与 STM32 工具链自动化，单个 Windows 可执行文件。</p>

<p>
<a href="https://github.com/HMJLT/keil5-toolbox/releases/latest"><img src="https://img.shields.io/badge/release-v2.1.0-0A84FF?style=flat-square" alt="Release"></a>
<img src="https://img.shields.io/badge/Rust-2021-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
<img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows">
<img src="https://img.shields.io/badge/MCP-20%20tools-6E56CF?style=flat-square" alt="MCP">
<img src="https://img.shields.io/badge/license-MIT-2F9E44?style=flat-square" alt="License">
</p>

[在线主页](https://hmjlt.github.io/keil5-toolbox/) · [下载](https://github.com/HMJLT/keil5-toolbox/releases/latest) · [工具参考](#mcp-工具参考) · [实现说明](#实现说明)

</div>

---

## 概述

Keil5 Toolbox 处理 µVision 5 工程开发中的两项独立需求：

1. **界面本地化** —— 将 `UV4.exe` 内的菜单、对话框与字符串表替换为中文，采用等长字节覆盖，不修改 PE 结构，可完整还原。
2. **工具链自动化** —— 以 [Model Context Protocol](https://modelcontextprotocol.io/) 服务形式暴露 20 个工具，使 AI 客户端可以解析工程、编译、读取并解释错误、修改源码、烧录与调试，并输出 Flash/RAM 占用、模块依赖、链接映射等工程分析结果。

程序为单文件 Rust 实现，无第三方 crate、无运行时依赖，不释放脚本或子进程解释器。

**已核验数据**：汉化命中 2,849 条资源字符串；`verify` 逐字节比对结果为槽位外改动 0 字节，目标文件长度 12,765,464 字节保持不变；产物 674,304 字节。

---

## 能力

### 界面本地化

| 项目 | 说明 |
| --- | --- |
| 覆盖范围 | 菜单（`RT_MENU`）、对话框（`RT_DIALOG`/`DLGTEMPLATEEX`）、字符串表（`RT_STRING`），共 246 个对话框 |
| 写入方式 | 等长字节覆盖，不重排资源、不修改节表、不影响签名段 |
| 编码处理 | 控件与标题分流写入，见[实现说明](#编码分流) |
| 可逆性 | 改前生成 `UV4.exe.keilcn-bak` 与 SHA-256；一键还原 |
| 校验 | `keil5-toolbox verify` 输出逐字节差异报告 |
| 授权影响 | 不修改启动路径、快捷方式与注册表，Community 授权校验正常通过 |

### 工程分析

| 功能 | 输出 |
| --- | --- |
| 工程体检 | 结构与分组统计、Flash/RAM 占用与余量、依赖排行，写入报告文件 |
| 内存余量 | 读取 `IRAM`/`IROM` 计算芯片容量，与链接结果比对给出百分比 |
| 模块依赖 | 扫描 `#include` 生成引用图，标记循环依赖与孤立头文件 |
| 链接映射 | 解析 armlink map 双表结构，输出模块级 Code/RO/RW/ZI 排行 |
| 编译审查 | 警告按类型与文件聚合，给出收敛优先级 |

### MCP 接口

以 stdio 承载 JSON-RPC，客户端配置示例：

```json
{
  "mcpServers": {
    "keil": {
      "command": "C:\\path\\to\\Keil5Toolbox.exe",
      "args": ["mcp"],
      "env": { "KEIL_PROJECT": "E:\\project\\MDK-ARM\\app.uvprojx" }
    }
  }
}
```

接入后可按任务粒度下达指令，例如：

> 读取 `main.c` 第 30 行，将常量 100 改为 200，编译；若报错则依据诊断修复并重新编译，最后烧录。

---

## 快速开始

1. 从 [Releases](https://github.com/HMJLT/keil5-toolbox/releases/latest) 获取 `Keil5Toolbox.exe`，直接运行（无需安装）。
2. 点击「开始汉化」：自动定位 `UV4.exe`、备份并写入；点击「还原英文原版」可回退。
3. 点击「复制 AI 接入配置」，粘贴到 MCP 客户端配置并重启客户端。
4. 如需高 DPI 环境下的菜单残影修复，点击「开启 DPI 兼容」。

命令行接口：

```
keil5-toolbox                      图形界面
keil5-toolbox mcp                  MCP 服务（stdio）
keil5-toolbox apply | revert       应用 / 还原汉化
keil5-toolbox status | verify      状态 / 逐字节校验
keil5-toolbox list | export        列出可替换字符串 / 导出对照表
keil5-toolbox dpi on | off | status  DPI 兼容开关
keil5-toolbox check                自检
```

---

## MCP 工具参考

### 工程 · PROJECT

| 工具 | 说明 |
| --- | --- |
| `keil_doctor` | 环境自检：Keil 安装、编译器、工程路径可用性 |
| `keil_discover` | 递归扫描目录，定位 `.uvprojx` |
| `keil_project` | 解析器件型号、Pack、分组与文件树 |

### 编译 · BUILD

| 工具 | 说明 |
| --- | --- |
| `keil_build` | 增量编译（`UV4 -b`） |
| `keil_rebuild` | 全量重编（`-r`） |
| `keil_clean` | 清理产物（`-c`） |
| `keil_errors` | 逐条解析 armclang 与链接器诊断 |
| `keil_explain` | 错误码说明与修复建议 |

### 源码 · SOURCE

| 工具 | 说明 |
| --- | --- |
| `keil_sread` | 按区间读取源码，带行号 |
| `keil_sedit` | 按行替换，写入前自动备份 |
| `keil_ssearch` | 工程全文检索 |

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
| `keil_audit` | 聚合编译警告，给出收敛优先级 |

---

## 实现说明

### 编码分流

µVision 为 MFC 程序，同一对话框内存在两套互斥的文本解码路径，方向写反会导致该类文本显示为 `?`：

| 位置 | 运行时解码 | 写入格式 |
| --- | --- | --- |
| 控件文字、菜单项、字符串表 | CP1252 | 汉字按「目标字符的 CP1252 编码」拆为 UTF-16 低字节序列，例如 `d7 00 d4 00` |
| 对话框标题 | 系统 ANSI（CP936） | 标准 UTF-16 中文 |

例外为 `Options for Target` 的十个页签：本质是 `SysTabControl32` 子项而非标题，按 CP1252 处理，在实现中以对话框 ID 白名单单独声明。

### 可逆性与校验

- 写入前备份原文件与 SHA-256 摘要，还原时校验摘要一致。
- `verify` 以原文件为基准逐字节比对，输出「槽位外改动字节数」；当前结果为 0。
- 仅修改 `UV4.exe` 本体，不触碰注册表、快捷方式、环境变量。

### 依赖

无第三方 crate。所需能力均为自实现：JSON 序列化、SHA-256、PE 头与资源目录遍历、`DLGTEMPLATEEX` 读写、`.uvprojx` 容错解析（兼容旧版本写出的不配对标签）、armlink map 双表解析。

---

## 架构

```
Keil5Toolbox.exe
├── GUI                 Win32 自绘窗口，DPI 感知
├── 本地化引擎
│   ├── pe.rs           PE 头、节表、资源目录
│   ├── res.rs          RT_DIALOG / RT_MENU / RT_STRING 编解码
│   ├── gbk.rs          CP1252 走私与 CP936 标题双通道
│   ├── patch.rs        等长覆盖、备份、还原、校验
│   └── dict/           内嵌中英对照字典（编译期 include_str!）
└── MCP 服务
    ├── mcp.rs          JSON-RPC、uvprojx 解析、构建日志解析、15 个工具
    └── flow.rs         inventory / memory / modules / map / audit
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

- 环境：Windows 11，Keil MDK 5.38a
- 汉化：2,849 条字符串命中，246 个对话框，`verify` 槽位外改动 0 字节
- 工具链：对真实 RoboMaster 工程执行编译、烧录与调试；`keil_memory` 输出 Flash 89.4 KB / 1.00 MB、RAM 58.1 KB / 192 KB，与 Keil 构建输出一致
- 产物：674,304 字节，SHA-256 `40C320A57D7CFE25B678013B66FA48ABD59FBFCDB0B16B089D4CDD1C86D87C98`

---

## 与上游的关系

MCP 层二次开发自 [ZMC1011/dsh-keil-mcp](https://github.com/ZMC1011/dsh-keil-mcp)（MIT，Copyright © 2026 ZMC1011）。差异：

- 以 Rust 重写并静态编入本程序，不依赖 Python 与 pyOCD
- 移除 12 个基于 pyOCD 的 `probe_*` 工具（与 UV4 争用调试端口）
- 补充 armclang `error: #20:`、链接器 `L6218E` 等诊断格式
- 修正上游对 `12 Warning(s)` 尾部空格的计数偏差
- 新增 5 个分析类工具

## 许可

[MIT](LICENSE) © 2026 HUMU