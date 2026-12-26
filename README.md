<div align="center">

<img src="docs/screenshot.png" alt="Keil5 Toolbox" width="620">

<h1>Keil5 Toolbox</h1>

<p><b>把 Keil µVision 5 变成中文，把 STM32 全流程交给 AI。</b></p>

<p>单个 exe · 零依赖 · 不装 Python · 可一键还原</p>

[![Release](https://img.shields.io/badge/release-v2.1-blue?style=flat-square)](https://github.com/HMJLT/keil5-toolbox/releases)
[![Rust](https://img.shields.io/badge/Rust-2021-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?style=flat-square&logo=windows&logoColor=white)]()
[![MCP](https://img.shields.io/badge/MCP-20%20tools-8A2BE2?style=flat-square)](https://modelcontextprotocol.io/)
[![Size](https://img.shields.io/badge/exe-660%20KB-lightgrey?style=flat-square)]()
[![License](https://img.shields.io/badge/license-MIT-green?style=flat-square)](LICENSE)

[🌐 在线主页](https://hmjlt.github.io/keil5-toolbox/) · [⬇ 下载 v2.1.0](https://github.com/HMJLT/keil5-toolbox/releases/latest)

</div>

---

## 这是什么

一个 660 KB 的 Rust 单文件程序，做两件通常需要两套工具才能做的事：

| | 能力 | 说明 |
| --- | --- | --- |
| 🈶 | **界面汉化** | 把 `UV4.exe` 的菜单、对话框、字符串表换成中文，**等长字节覆盖**，文件大小与结构不变，随时一键还原 |
| 🤖 | **AI 全流程** | exe 本身就是 MCP 服务，暴露 **20 个工具**，AI 可以直接改代码 → 编译 → 读错误 → 再改 → 烧录 → 查内存 |
| 🩺 | **工程体检** | 一键出报告：结构分类、Flash/RAM 余量、模块依赖、编译审查 |
| 🖥 | **零依赖** | 纯 Rust 手写 Win32 + 自己的 JSON/PE/uvprojx/map 解析器，**没有任何第三方 crate** |

> 汉化命中 **2,849 条**资源字符串，`verify` 逐字节校验：槽位外 **0 字节**改动，文件等长 12,765,464。

---

## 快速开始

1. 下载 `Keil5Toolbox.exe`（Release 里）
2. 双击 → 点「开始汉化」（自动备份原版）
3. 想让 AI 接管：点「复制 AI 接入配置」，粘到 MCP 客户端的 `mcpServers`

```json
{
  "mcpServers": {
    "keil": {
      "command": "C:\\path\\to\\Keil5Toolbox.exe",
      "args": ["mcp"],
      "env": { "KEIL_PROJECT": "E:\\proj\\MDK-ARM\\app.uvprojx" }
    }
  }
}
```

4. 重启客户端，对 AI 说：

> 读 `main.c` 第 30 行，把 100 改成 200，编译，有错就修，最后烧进去

---

## 20 个 MCP 工具

<table>
<tr><td valign="top" width="50%">

**工程**
| 工具 | 作用 |
| --- | --- |
| `keil_doctor` | 环境自检 |
| `keil_discover` | 扫目录找 `.uvprojx` |
| `keil_project` | 解析芯片 / Pack / 分组 |

**编译**
| 工具 | 作用 |
| --- | --- |
| `keil_build` | 增量编译 |
| `keil_rebuild` | 全量重编 |
| `keil_clean` | 清理产物 |
| `keil_errors` | 逐条解析编译错误 |
| `keil_explain` | 解释错误码 + 修复建议 |

</td><td valign="top" width="50%">

**代码**
| 工具 | 作用 |
| --- | --- |
| `keil_sread` | 带行号读源码 |
| `keil_sedit` | 按行替换（自动备份） |
| `keil_ssearch` | 全工程搜索 |

**烧录 / 调试**
| 工具 | 作用 |
| --- | --- |
| `keil_flash` | 烧录（需 `confirm:true`） |
| `keil_debug` | 无头调试（断点 / 运行 / 打印） |
| `keil_open` | GUI 打开工程 |
| `keil_last_log` | 读最近日志 |

</td></tr>
</table>

**全流程分析**

| 工具 | 作用 |
| --- | --- |
| `keil_inventory` | 按**分组 / 类型 / 目录**分类统计，列最大文件 —— 大工程分片梳理 |
| `keil_memory` | 读 `IRAM/IROM` 算芯片容量，对比占用，出百分比条 —— **Flash/RAM 余量** |
| `keil_modules` | 扫 `#include` 依赖图：被引排行、循环依赖、孤儿头文件 |
| `keil_map` | 解析链接 map，**模块级** Code/RO/RW/ZI 排行 |
| `keil_audit` | 警告按类型 + 文件聚合，给收敛优先级 |

---

## 工程体检

点一下按钮，自动找工程 → 跑三项分析 → 记事本打开报告：

```
Flash 已用 89.4 KB / 1.00 MB   [##------------------------] 8.7%   剩余 934.6 KB
RAM   已用 58.1 KB / 192.0 KB  [########------------------] 30.3%  剩余 133.9 KB

结构：HAL 29 个 1.63 MB / FreeRTOS 10 个 473 KB / 电控算法 4 个 12.72 MB
依赖：cmsis_os.h 被 21 个文件引用，detect_task.h 被 15 个
占用：gimbal_task.o 4.0 KB 居首，heap_4.o 吃 24 KB RAM
```

---

## 汉化原理：为什么不会满屏 `??`

µVision 是 MFC 程序，**同一个对话框里，控件文字和对话框标题走两套互斥编码**：

| 位置 | 运行时按什么解码 | 正确写法 |
| --- | --- | --- |
| 控件文字 / 菜单 / 字符串表 | `CP1252` | 汉字按「UTF-16 低字节 = 该字 CP1252 编码」走私（如 `d7 00 d4 00`） |
| 对话框标题 | 本机 ANSI（`CP936`） | 正常中文 UTF-16 |

写反了必有一半变问号。唯一例外是 `Options for Target` 的十个页签——看着像标题，实际是 `SysTabControl32` 子项，走 CP1252，所以按对话框 ID 单列白名单。

技术约束：

- **等长覆盖**：只改槽位内字节，不搬资源、不改 PE 结构、不动签名段
- **可逆**：原版备份 `UV4.exe.keilcn-bak` + `.sha256`
- **可验证**：`verify` 逐字节对比，给出"槽位外改动 = 0"的证据

---

## 架构

```
Keil5Toolbox.exe
├── GUI 层       自绘 Win32（无第三方 UI 库），DPI 感知，防呆交互
├── 汉化引擎
│   ├── pe.rs      PE 头 / 节表 / 资源目录解析
│   ├── res.rs     RT_DIALOG(DLGTEMPLATEEX) / RT_MENU / RT_STRING 读写
│   ├── gbk.rs     CP1252 走私 + CP936 标题 双通道编码
│   ├── patch.rs   等长覆盖 + 备份 + 还原 + 逐字节校验
│   └── dict/      1900 条中英对照字典（内嵌编译期）
└── MCP 服务（stdio JSON-RPC）
    ├── mcp.rs     手写 JSON + uvprojx 容错解析 + 三格式日志解析 + 15 工具
    └── flow.rs    inventory / memory / modules / map / audit 5 个分析工具
```

**零依赖**意味着：自己的 JSON 序列化、自己的 SHA-256、自己的 PE 遍历、自己的 `.uvprojx` 容错解析（含修复 Keil 老版本写出的不配对标签）、自己的 armlink map 双表解析。

---

## 从源码构建

```bash
# 需要 Rust 1.70+
cargo build --release
# 产物 target/release/keil5-toolbox.exe
```

无网络依赖（没有 crate 要下载）。

命令行用法：

```
keil5-toolbox                    # 图形界面
keil5-toolbox mcp                # 作为 MCP 服务（stdio）
keil5-toolbox status|verify      # 汉化状态 / 校验
keil5-toolbox apply|revert       # 应用 / 还原
keil5-toolbox list|export        # 列出可替换字符串 / 导出对照表
keil5-toolbox dpi on|off|status  # DPI 兼容开关
keil5-toolbox check              # 自检
```

---

## 和上游的关系

MCP 部分二次开发自 [ZMC1011/dsh-keil-mcp](https://github.com/ZMC1011/dsh-keil-mcp)（MIT，Copyright © 2026 ZMC1011）。

主要改动：

- **纯 Rust 零依赖重写**（上游 Python + pyOCD），编进同一个 exe，不释放脚本、不调解释器
- 去掉 12 个依赖 pyOCD 的 `probe_*` 工具（会和 UV4 抢调试口）
- 补 armclang `error: #20:` 与链接器 `L6218E` 诊断格式
- 修上游 `12 Warning(s)` 尾部空格导致的计数少 1 的 bug
- 新增 5 个全流程分析工具

---

## License

[MIT](LICENSE) © 2026 HUMU

汉化与全流程分析部分原创；MCP 协议实现参考上游并保留署名。