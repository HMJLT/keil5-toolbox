//! Template-based project initialization and read-only telemetry.
use super::{i_arg, s_arg, J};
use std::os::windows::{fs::MetadataExt, process::CommandExt};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    for entry in fs::read_dir(source).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source_path = entry.path();
        let metadata = fs::symlink_metadata(&source_path).map_err(|e| e.to_string())?;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(format!("模板包含重解析点：{}", source_path.display()));
        }
        if entry.file_name() == ".git" {
            continue;
        }
        let output = destination.join(entry.file_name());
        if metadata.is_dir() {
            fs::create_dir(&output).map_err(|e| e.to_string())?;
            copy_tree(&source_path, &output)?;
        } else if metadata.is_file() {
            fs::copy(&source_path, &output).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub(super) fn project_init(args: &J) -> Result<String, String> {
    let template_arg = PathBuf::from(s_arg(args, "template"));
    let destination = PathBuf::from(s_arg(args, "destination"));
    let project = PathBuf::from(s_arg(args, "project_file"));
    if !template_arg.is_absolute() || !destination.is_absolute() {
        return Err("template 和 destination 必须是绝对路径".into());
    }
    if project
        .extension()
        .and_then(|v| v.to_str())
        .map(|v| v.eq_ignore_ascii_case("uvprojx"))
        != Some(true)
        || !project
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("project_file 必须是模板内的 .uvprojx 相对路径".into());
    }
    let template = template_arg.canonicalize().map_err(|e| e.to_string())?;
    if !template.join(&project).is_file() {
        return Err("模板内未找到指定工程".into());
    }
    let name = destination.file_name().ok_or("需要新建目录名")?;
    let parent = destination
        .parent()
        .ok_or("缺少目标父目录")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let destination = parent.join(name);
    if parent.starts_with(&template) || destination.exists() {
        return Err("目标必须位于模板外且尚不存在".into());
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let staging = parent.join(format!(".keil-init-{}-{stamp}", std::process::id()));
    fs::create_dir(&staging).map_err(|e| e.to_string())?;
    let result = copy_tree(&template, &staging).and_then(|()| {
        super::parse_project(&staging.join(&project), "")?;
        fs::rename(&staging, &destination).map_err(|e| e.to_string())
    });
    if let Err(error) = result {
        return match fs::remove_dir_all(&staging) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(format!(
                "{error}；临时目录 {} 清理失败：{cleanup}",
                staging.display()
            )),
        };
    }
    Ok(destination
        .join(project)
        .display()
        .to_string()
        .trim_start_matches(r"\\?\")
        .to_string())
}

pub(super) fn serial_read(args: &J) -> Result<String, String> {
    let port = s_arg(args, "port").to_ascii_uppercase();
    if !port
        .strip_prefix("COM")
        .and_then(|n| n.parse::<u16>().ok())
        .is_some_and(|n| n > 0)
        || !port.bytes().skip(3).all(|b| b.is_ascii_digit())
    {
        return Err("port 必须是 COM 端口号，例如 COM3".into());
    }
    let format = s_arg(args, "format");
    let utf8 = match format.as_str() {
        "" | "base64" => false,
        "utf8" => true,
        _ => return Err("format 只支持 base64 或 utf8".into()),
    };
    let baud = i_arg(args, "baud", 115200);
    let duration = i_arg(args, "duration_ms", 1000);
    if !(1..=15_000).contains(&duration) || !(300..=4_000_000).contains(&baud) {
        return Err("duration_ms 范围 1–15000，baud 范围 300–4000000".into());
    }
    // A fixed script receives only validated values. Binary frames are preserved as base64.
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$port = [System.IO.Ports.SerialPort]::new($env:KEIL_CAPTURE_PORT, [int]$env:KEIL_CAPTURE_BAUD)
$limit = [int]$env:KEIL_CAPTURE_MS
$bytes = [System.IO.MemoryStream]::new()
$buffer = [byte[]]::new(4096)
try {
    $port.Open()
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt $limit -and $bytes.Length -lt 65536) {
        $count = [Math]::Min([Math]::Min($port.BytesToRead, $buffer.Length), 65536 - $bytes.Length)
        if ($count -le 0) { Start-Sleep -Milliseconds 5; continue }
        $port.ReadTimeout = 50
        try { $read = $port.Read($buffer, 0, [int]$count) }
        catch [System.TimeoutException] { continue }
        $bytes.Write($buffer, 0, $read)
    }
    if ($env:KEIL_CAPTURE_FORMAT -eq 'utf8') {
        [Console]::Write([System.Text.Encoding]::UTF8.GetString($bytes.ToArray()))
    } else {
        [Console]::Write([Convert]::ToBase64String($bytes.ToArray()))
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally { $port.Dispose(); $bytes.Dispose() }
"#;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("KEIL_CAPTURE_PORT", port)
        .env("KEIL_CAPTURE_FORMAT", if utf8 { "utf8" } else { "base64" })
        .env("KEIL_CAPTURE_BAUD", baud.to_string())
        .env("KEIL_CAPTURE_MS", duration.to_string())
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(J::Obj(vec![(
        (if utf8 { "text" } else { "data_base64" }).into(),
        J::Str(String::from_utf8_lossy(&output.stdout).into_owned()),
    )])
    .to_json())
}

pub(super) fn pid_analyze(args: &J) -> Result<String, String> {
    let mut csv = s_arg(args, "csv");
    let file = s_arg(args, "file");
    if !file.is_empty() {
        if !csv.is_empty() {
            return Err("csv 和 file 仅提供一个".into());
        }
        let file = PathBuf::from(file);
        if !file.is_absolute() || !file.is_file() {
            return Err("file 必须是 CSV 普通文件的绝对路径".into());
        }
        fs::File::open(file)
            .map_err(|e| e.to_string())?
            .take(1_048_577)
            .read_to_string(&mut csv)
            .map_err(|e| e.to_string())?;
    }
    analyze_step(&csv)
}

fn analyze_step(csv: &str) -> Result<String, String> {
    if csv.len() > 1_048_576 {
        return Err("CSV 最大 1 MiB".into());
    }
    let mut lines = csv
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| !line.trim().is_empty());
    if lines.next().map(str::trim) != Some("time_s,setpoint,measurement") {
        return Err("CSV 表头应为 time_s,setpoint,measurement".into());
    }
    let mut rows: Vec<[f64; 3]> = Vec::new();
    for line in lines {
        let fields: Vec<_> = line
            .split(',')
            .map(|field| field.trim().parse::<f64>())
            .collect();
        let [Ok(t), Ok(target), Ok(value)] = fields.as_slice() else {
            return Err(format!("第 {} 个样本需要三个数值", rows.len() + 1));
        };
        if ![t, target, value].iter().all(|n| n.is_finite())
            || rows.last().is_some_and(|row| *t <= row[0])
        {
            return Err("数值须有限，时间须严格递增".into());
        }
        rows.push([*t, *target, *value]);
    }
    let first = rows.first().ok_or("缺少样本")?;
    let step = rows
        .iter()
        .position(|row| row[1] != first[1])
        .ok_or("未检测到设定值阶跃")?;
    let [start, target, _] = rows[step];
    let after = &rows[step..];
    if after.len() < 3 || after.iter().any(|row| row[1] != target) {
        return Err("需要单次阶跃及至少三个阶跃后样本".into());
    }
    let change = target - first[1];
    let direction = change.signum();
    let amplitude = change.abs();
    let excursion = after
        .iter()
        .map(|row| (row[2] - target) * direction)
        .fold(0.0, f64::max);
    let mean = after
        .iter()
        .map(|row| (row[2] - target).abs() / after.len() as f64)
        .sum::<f64>();
    let band = 0.02 * amplitude;
    let suffix = after
        .iter()
        .rposition(|row| (row[2] - target).abs() > band)
        .map_or(0, |i| i + 1);
    let settled = after
        .get(suffix)
        .filter(|_| after.len() - suffix >= 3)
        .map(|row| row[0] - start);
    let last = after[after.len() - 1];
    let overshoot = 100.0 * (excursion / amplitude);
    if ![
        amplitude,
        overshoot,
        mean,
        last[0] - start,
        target - last[2],
    ]
    .iter()
    .all(|n| n.is_finite())
    {
        return Err("样本数值范围过大".into());
    }
    Ok(J::Obj(vec![
        ("post_step_samples".into(), J::Num(after.len() as f64)),
        ("observed_seconds".into(), J::Num(last[0] - start)),
        ("overshoot_percent".into(), J::Num(overshoot)),
        ("mean_absolute_error".into(), J::Num(mean)),
        ("final_error".into(), J::Num(target - last[2])),
        (
            "observed_settling_seconds_2pct".into(),
            settled.map_or(J::Null, J::Num),
        ),
    ])
    .to_json())
}
