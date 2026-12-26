//! 仅在原编码可无损往返、备份已持久化之后替换源码。
use super::{check_file, J};
use crate::enc::SourceEncoding;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static EDIT: Mutex<()> = Mutex::new(());

fn line_number(a: &J, key: &str) -> Result<usize, String> {
    match a.get(key) {
        Some(J::Num(n)) if n.fract() == 0.0 && *n > 0.0 => Ok(*n as usize),
        // 接受旧客户端按旧版 schema 传入的十进制字符串。
        Some(J::Str(s)) => s
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("{key} 必须为正整数")),
        _ => Err(format!("{key} 必须为正整数")),
    }
}

pub fn tool_sedit(a: &J) -> Result<String, String> {
    let start = line_number(a, "start_line")?;
    let end = line_number(a, "end_line")?;
    let new = match a.get("new_content") {
        Some(J::Str(s)) if !s.contains('\0') => s,
        _ => return Err("new_content 必须是有效文本，传入空字符串可删除所选行".into()),
    };
    let _guard = EDIT.lock().map_err(|_| "上次编辑异常，需重启服务")?;
    let p = check_file(a)?;
    let original = fs::read(&p).map_err(|e| format!("读取源码失败：{e}"))?;
    let (encoding, text) =
        SourceEncoding::read(&original).ok_or("文件含二进制数据或无法无损解码，未修改")?;
    let (edited, n) = replace_lines(&text, start, end, new)?;
    let output = encoding
        .encode(&edited)
        .ok_or("新内容无法用原文件编码表示，未修改")?;
    let backup = save(&p, &original, &output).map_err(|e| format!("备份或写入失败：{e}"))?;
    Ok(format!(
        "已改 {}\n替换 {} 行\n备份 {}",
        p.display(),
        n,
        backup.display()
    ))
}

fn eol(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn replace_lines(
    text: &str,
    start: usize,
    end: usize,
    new: &str,
) -> Result<(String, usize), String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    if start == 0 || end < start || end > lines.len() {
        return Err(format!(
            "行号范围 {start}..{end} 非法（文件共 {} 行）",
            lines.len()
        ));
    }
    let selected = &lines[start - 1..end];
    let default = selected
        .iter()
        .chain(lines.iter())
        .map(|s| eol(s))
        .find(|s| !s.is_empty())
        .unwrap_or("\n");
    let tail = eol(lines[end - 1]);
    let mut out = lines[..start - 1].concat();
    let mut count = 0;
    for line in new.lines() {
        if count > 0 {
            let sep = selected
                .get(count - 1)
                .map(|s| eol(s))
                .filter(|s| !s.is_empty());
            out.push_str(sep.unwrap_or(default));
        }
        out.push_str(line);
        count += 1;
    }
    if count != 0 {
        out.push_str(tail);
    } else if tail.is_empty() && start > 1 {
        // 删除文件末尾无换行的最后一行，剩余文件继续保持无末尾换行。
        out.truncate(out.len() - eol(lines[start - 2]).len());
    }
    out.extend(lines[end..].iter().copied());
    Ok((out, count))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn save(path: &Path, original: &[u8], output: &[u8]) -> io::Result<PathBuf> {
    let parent = path.parent().unwrap_or(Path::new("."));
    let dir = parent.join(".keil-mcp-backups");
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请指定符号链接指向的源文件",
        ));
    }
    fs::create_dir_all(&dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let id = format!("{name}.{}.{stamp}", std::process::id());
    let backup = dir.join(format!("{id}.bak"));
    write_new(&backup, original)?;
    let tmp = parent.join(format!(".{id}.tmp"));
    write_new(&tmp, output)?;
    if fs::read(path)? != original {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "编辑期间文件已被外部修改，已取消替换",
        ));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = Path::new("target").join(format!("sedit-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("main.c")
    }

    fn edit(path: &Path, new: &str) -> Result<String, String> {
        tool_sedit(&J::Obj(vec![
            ("file".into(), J::Str(path.display().to_string())),
            ("start_line".into(), J::Num(2.0)),
            ("end_line".into(), J::Num(2.0)),
            ("new_content".into(), J::Str(new.into())),
        ]))
    }

    #[test]
    fn source_and_backup_keep_bom_encoding_and_crlf() {
        use SourceEncoding::*;
        let path = fixture("encoding");
        for enc in [Utf8, Utf8Bom, Utf16Le, Utf16Be, Gbk] {
            let input = enc.encode("测试\r\nold\r\nlast\r\n").unwrap();
            fs::write(&path, &input).unwrap();
            let msg = edit(&path, "替换\n第二行\n").unwrap();
            let backup = msg.lines().last().unwrap().strip_prefix("备份 ").unwrap();
            assert_eq!(fs::read(backup).unwrap(), input);
            assert_eq!(
                fs::read(&path).unwrap(),
                enc.encode("测试\r\n替换\r\n第二行\r\nlast\r\n").unwrap()
            );
        }
    }

    #[test]
    fn mixed_and_missing_line_endings() {
        let s = "first\nold\r\nlast";
        assert_eq!(
            replace_lines(s, 2, 2, "new").unwrap().0,
            "first\nnew\r\nlast"
        );
        assert_eq!(replace_lines(s, 2, 3, "1\n2\n").unwrap().0, "first\n1\r\n2");
        assert_eq!(replace_lines(s, 3, 3, "").unwrap().0, "first\nold");
        assert_eq!(replace_lines(s, 1, 1, "").unwrap().0, "old\r\nlast");
        assert!(replace_lines(s, 1, 4, "x").is_err());
    }

    #[test]
    fn backup_failure_does_not_touch_source() {
        let path = fixture("blocked");
        fs::write(&path, "first\nlast").unwrap();
        fs::write(path.with_file_name(".keil-mcp-backups"), "blocked").unwrap();
        assert!(edit(&path, "x").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"first\nlast");
    }

    #[test]
    fn reject_binary_invalid_bom_and_lossy_replacements() {
        let path = fixture("reject");
        for bytes in [
            b"a\0\nb".to_vec(),
            b"\xff\xfe\x61".to_vec(),
            SourceEncoding::Gbk.encode("测试\nlast").unwrap(),
        ] {
            fs::write(&path, &bytes).unwrap();
            assert!(edit(&path, "🧪").is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}
