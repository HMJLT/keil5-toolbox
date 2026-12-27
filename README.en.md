[简体中文](README.md) · **English**

# Keil5 Toolbox

Keil5 Toolbox is a Windows utility for engineers working with Keil µVision 5. It can translate the IDE’s menus, context menus and dialogs into Simplified Chinese. It also provides a Model Context Protocol (MCP) server that gives an AI client full control of a `.uvprojx` project: create and edit sources, build incrementally or fully, read complete diagnostics, flash, and audit every call. **You can use the server with the original English IDE.**

[Download Keil5Toolbox.exe](https://github.com/HMJLT/keil5-toolbox/releases/download/v2.3.0/Keil5Toolbox.exe) · [SHA-256 checksum](https://github.com/HMJLT/keil5-toolbox/releases/download/v2.3.0/Keil5Toolbox.exe.sha256) · [v2.3.0 release notes](https://github.com/HMJLT/keil5-toolbox/releases/tag/v2.3.0)

<img src="https://img.shields.io/github/downloads/HMJLT/keil5-toolbox/total?style=flat-square&label=downloads" alt="Total downloads">

<img src="docs/screenshot.png" width="560" alt="Keil5 Toolbox in Chinese, with the selected µVision executable, localization and restore buttons, DPI compatibility and local MCP controls">

## Try localization on a copy

The reference build is µVision 5.43. Some controls rely on Windows ANSI code page 936 (GBK). Other locales and IDE versions can produce garbled text or leave labels in English. Editing a signed executable can invalidate its signature. Keep an independent copy of the original and check your installation policy before changing a managed workstation.

Download both files into the same directory. Open PowerShell there and compare the digest before running Toolbox.

```powershell
$actual = (Get-FileHash .\Keil5Toolbox.exe -Algorithm SHA256).Hash
$expected = ((Get-Content .\Keil5Toolbox.exe.sha256 -Raw).Trim() -split '\s+')[0]
if ($actual -ne $expected) { throw 'Checksum mismatch' }
```

Set `$source` to your installed executable. These commands create a fresh test directory, copy the file and preview the translation plan. The copy is for byte-level tests and may lack DLLs needed to launch the IDE.

```powershell
$source = 'C:\Keil_v5\UV4\UV4.exe'
$trial = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
$uv4 = Join-Path $trial.FullName 'UV4.exe'
Copy-Item -LiteralPath $source -Destination $uv4
$before = (Get-FileHash $uv4).Hash
.\Keil5Toolbox.exe apply --target $uv4 --dry-run | Out-Host
```

Review the counts, then run the round trip. The first write creates `UV4.exe.keilcn-bak` and `UV4.exe.keilcn-bak.sha256` beside the copy. Keep them together.

```powershell
.\Keil5Toolbox.exe apply --target $uv4 --no-registry | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Apply failed' }
.\Keil5Toolbox.exe verify --target $uv4 | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Verification failed. Inspect the report and keep both backup files.' }
.\Keil5Toolbox.exe revert --target $uv4 --no-registry | Out-Host
if ($LASTEXITCODE -ne 0 -or (Get-FileHash $uv4).Hash -ne $before) { throw 'Restore failed' }
```

`--no-registry` is valid only for `apply` and `revert`. It skips the current user’s µVision menu cache. Normally, Toolbox renames existing cache keys on apply and attempts to restore them on revert. A newly created key can prevent restoration of the old layout.

### Use the installed IDE

1. Close µVision and launch Toolbox. Check the path and use **更换文件** (Change file) if needed.
2. Choose **开始汉化** (Apply Chinese). Reopen µVision and check the menus and project dialogs you use.
3. To roll back, close µVision and choose **还原英文原版** (Restore original). Restore before upgrading µVision.

If a checksum fails or the program has changed since backup, keep the current file and both backup files. Recover the matching version from a known-good copy or installer. Avoid `--force` during recovery. It can replace the original backup with the current executable. DPI compatibility is a separate per-user setting and must be switched off separately.

## Connect an MCP client

**Use stdio for a single client.** The client launches Toolbox and exchanges one JSON-RPC message per line. The GUI and HTTP listener can stay closed. Adjust all three paths in this example.

```json
{
  "mcpServers": {
    "keil": {
      "command": "C:\\Tools\\Keil5Toolbox.exe",
      "args": ["mcp"],
      "env": {
        "KEIL_UV4": "C:\\Keil_v5\\UV4\\UV4.exe"
      }
    }
  }
}
```

Start with `keil_doctor` and `keil_project` to check the IDE path, project and target names. **The project is never configured through the environment.** Every call passes it explicitly:

```json
{"name":"keil_build","arguments":{"project":"C:\\Firmware\\MDK-ARM\\app.uvprojx"}}
```

Install the compiler, device packs and probe drivers required by your project.

**For a local HTTP client**, use **启动服务** (Start service) in the GUI or run the following command.

```powershell
.\Keil5Toolbox.exe mcp --http --port 8787
```

Send JSON-RPC requests to `POST http://127.0.0.1:8787/mcp` with `Content-Type: application/json` and a content length. The server returns JSON responses and accepts notifications with HTTP 202. It has no SSE transport. `GET /` shows service status.

### All 27 tools

| Task | Tools |
| --- | --- |
| Locate the toolchain and inspect projects | `keil_doctor`, `keil_discover`, `keil_project`, `keil_inventory` |
| Inspect resource use and dependencies | `keil_memory`, `keil_modules`, `keil_map` |
| Build and clean | `keil_build`, `keil_rebuild`, `keil_clean` |
| Review compiler and linker output | `keil_errors`, `keil_explain`, `keil_last_log`, `keil_audit` |
| Read and search sources | `keil_sread`, `keil_ssearch` |
| Write sources | `keil_write`, `keil_edit`, `keil_scaffold` |
| Audit MCP usage | `keil_requests` |
| Project workflow | `keil_project_init`, `keil_serial_read`, `keil_pid_analyze` |
| Static review | `keil_review` |
| Launch µVision and operate a target | `keil_open`, `keil_debug`, `keil_flash` |

**Grant access only to trusted clients.** Tools run with your Windows permissions. The HTTP listener binds to loopback and has no client authentication. Other local processes can call it. Stop it when idle and avoid forwarding the port.

`keil_write` and `keil_edit` modify source files. Each write stores the original bytes in `.keil-mcp-backups` beside the file, and a file changed by another process during the write is left untouched. `keil_write` and `keil_scaffold` can also register a new file in the target's `.uvprojx` group, with a backup of the project file. Builds and rebuilds produce the artefacts the toolchain normally writes, cleaning removes intermediates, and debug scripts can affect connected hardware. Require approval in your client before invoking those tools.

Diagnostics are returned in full: `keil_build` and `keil_errors` list every error and warning rather than the first N. Each tool call is appended to `%ProgramData%\Keil5Toolbox\mcp.log` and can be read back with `keil_requests`.

`keil_flash` requires the JSON boolean `"confirm": true`. The client supplies this argument. Toolbox does not prompt a human again. Verify the project, target and attached board **before** authorizing the call. Success requires a zero exit code and programming followed by verification in the current run’s log.

## Settings and privacy

In **设置** (Settings), choose whether to start Toolbox at login, minimize to the tray or start the HTTP service automatically. These options default to off. Use **保存设置** (Save settings) to apply changes.

Configuration lookup starts with an absolute `KEIL5_TOOLBOX_CONFIG` path, then checks `%LOCALAPPDATA%\Keil5Toolbox\config.json` and finally `%ProgramData%\Keil5Toolbox\config.json`.

Toolbox makes no network requests. There is no telemetry, account or device identifier; the configuration file holds only the target path, MCP listen parameters, autostart and window behaviour. Usage is reported by a Shields.io badge aggregating GitHub release downloads.

## Build and test

Use stable Rust with the Windows MSVC toolchain, Visual Studio C++ Build Tools and a Windows SDK. The project has no external Rust dependencies.

```powershell
cargo build --release --offline --locked
cargo test --offline --locked
```

The build produces `target\release\keil5-toolbox.exe`. To repeat the optional round-trip test on a local original, set `KEIL_TEST_ORIGINAL` to its full path and run `cargo test --release --offline --locked local_uv4_round_trip -- --ignored`. The test works on a temporary copy.

On one 12,765,464-byte µVision 5.43 sample, Toolbox matched 3,094 strings and parsed 40 of 40 menus, 241 of 246 dialogs and 259 of 259 string tables. Verification passed, a second application produced identical bytes, and the restored SHA-256 matched the original. These checks cover file contents. They do not establish GUI rendering on other systems or operation on a physical target.

## License

[MIT](LICENSE). The MCP implementation builds on [dsh-keil-mcp](https://github.com/ZMC1011/dsh-keil-mcp). Keil MDK and associated vendor binaries are installed separately.
