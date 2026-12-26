//! 每轮 UV4 只写独立的新日志。历史 keil_flash.log 不参与成功判定。
use super::{find_project, run_uv4, s_arg, uv4_path, FLASH_LOG, J};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn verified(code: i32, log: &str, extra: &str) -> bool {
    if code != 0 {
        return false;
    }
    let mut programmed = false;
    let mut checked = false;
    for line in log.lines().chain(extra.lines()) {
        let l = format!(" {}", line.trim().to_ascii_lowercase()).replace(" 0 error(s)", "");
        if [
            "error",
            "fail",
            "abort",
            "cancel",
            "timeout",
            "timed out",
            "mismatch",
            "not verified",
        ]
        .iter()
        .any(|bad| l.contains(bad))
        {
            return false;
        }
    }
    for line in log.lines() {
        let step = line.trim().trim_end_matches('.');
        if step.eq_ignore_ascii_case("Programming Done") {
            programmed = true;
            checked = false;
        } else if programmed && step.eq_ignore_ascii_case("Verify OK") {
            checked = true;
        }
    }
    checked
}

pub fn tool_flash(a: &J) -> Result<String, String> {
    if !matches!(a.get("confirm"), Some(J::Bool(true))) {
        return Err("烧录需要显式传入布尔值 confirm: true，本次未执行。".into());
    }
    let project = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .join(find_project(a)?);
    let uv4 = uv4_path()?;
    let dir = project.parent().ok_or("找不到工程目录")?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let log = dir.join(format!("keil_flash.{}.{stamp}.log", std::process::id()));
    // 先验证日志可写且此前不存在，避免旧结果混入此次记录。
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&log)
        .map_err(|e| format!("无法新建本次日志，未执行烧录：{e}"))?;
    let mut args = vec![
        "-f".to_string(),
        project.display().to_string(),
        "-j0".to_string(),
        "-o".to_string(),
        log.display().to_string(),
    ];
    let target = s_arg(a, "target");
    if !target.is_empty() {
        args.push("-t".to_string());
        args.push(target);
    }
    let (code, extra, dt) = run_uv4(&uv4, &args, dir, 180);
    report(&log, code, &extra, dt)
}

fn report(log: &Path, code: i32, extra: &str, dt: f64) -> Result<String, String> {
    let text = crate::enc::read_text(log)
        .map_err(|e| format!("无法读取本次烧录日志，结果未知（退出码 {code}）：{e}"))?;
    let ok = verified(code, &text, extra);
    let mut tail = text.lines().rev().take(25).collect::<Vec<_>>();
    tail.reverse();
    let mut report = format!(
        "{}（退出码 {}，{:.1}s）\n{}\n--- 日志尾部 ---\n{}",
        if ok {
            "烧录成功，校验通过"
        } else {
            "烧录失败或未确认写入和校验均已完成"
        },
        code,
        dt,
        extra.chars().take(300).collect::<String>(),
        tail.join("\n")
    );
    if let Err(e) = fs::rename(log, log.with_file_name(FLASH_LOG)) {
        report.push_str(&format!(
            "\n更新最近日志失败：{e}。本次日志保留在 {}",
            log.display()
        ));
    }
    if ok {
        Ok(report)
    } else {
        Err(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_boolean_confirmation() {
        for value in [J::Null, J::Bool(false), J::Str("true".into()), J::Num(1.0)] {
            let a = J::Obj(vec![("confirm".into(), value)]);
            assert!(tool_flash(&a).unwrap_err().contains("confirm"));
        }
    }

    #[test]
    fn requires_program_then_verify_and_successful_exit() {
        let good = "Erase Done.\r\nProgramming Done.\r\nVerify OK.\r\nApplication running ...";
        assert!(verified(0, good, ""));
        assert!(verified(0, good, "0 Error(s), 0 Warning(s)."));
        assert!(!verified(0, good, "10 Error(s), 0 Warning(s)."));
        assert!(!verified(1, good, ""));
        assert!(!verified(-1, good, ""));
        assert!(!verified(0, good, "Error: Flash Download failed"));
        for log in [
            "",
            "Erase Done.",
            "Application running",
            "Programming Done.",
            "Verify OK.\nProgramming Done.",
            "Programming Done.\nVerify OK.\nDownload failed",
        ] {
            assert!(!verified(0, log, ""));
        }
    }

    #[test]
    fn never_falls_back_to_historical_log() {
        let dir = Path::new("target").join(format!("flash-check-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("current.log");
        fs::write(dir.join(FLASH_LOG), "Programming Done.\nVerify OK.").unwrap();
        assert!(report(&log, 0, "", 0.0).is_err());
        fs::write(&log, "Erase Done.").unwrap();
        assert!(report(&log, 0, "", 1.0).is_err());
        assert_eq!(
            fs::read_to_string(dir.join(FLASH_LOG)).unwrap(),
            "Erase Done."
        );
    }
}
