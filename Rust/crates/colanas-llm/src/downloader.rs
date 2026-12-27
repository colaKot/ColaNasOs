//! 模型下载器底层：流式 HTTP（断点续传 / 重定向）、sha256、zip 解压（纯 Rust，不再调用 Node 脚本）。

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(timeout_secs))
        .timeout_write(Duration::from_secs(timeout_secs))
        .redirects(8)
        .build()
}

fn http_error(e: ureq::Error, url: &str) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("HTTP {code}：{url}"),
        ureq::Error::Transport(t) => t.to_string(),
    }
}

/// 下载单个文件：跟随跳转、按已有文件大小发 Range 续传、节流进度回调；`on_progress` 返回 false 表示取消。
pub fn download_file<F>(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    user_agent: &str,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let start = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    let mut req = agent.get(url).set("User-Agent", user_agent);
    if start > 0 {
        req = req.set("Range", &format!("bytes={start}-"));
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(416, _)) if start > 0 => return Ok(()),
        Err(e) => return Err(http_error(e, url)),
    };
    let code = resp.status();
    if code == 416 && start > 0 {
        return Ok(());
    }
    if code != 200 && code != 206 {
        return Err(format!("HTTP {code}：{url}"));
    }
    let len = resp
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let (mut got, total, append) = if code == 206 {
        (start, start.saturating_add(len), true)
    } else {
        (0, len, false)
    };
    let mut file = if append {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(dest)
            .map_err(|e| format!("打开文件失败：{e}"))?
    } else {
        File::create(dest).map_err(|e| format!("创建文件失败：{e}"))?
    };
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut last = Instant::now() - Duration::from_millis(300);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消".to_string());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("读取下载流失败：{e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("写入失败：{e}"))?;
        got += n as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            on_progress(got, total);
        }
    }
    file.flush().map_err(|e| format!("写入失败：{e}"))?;
    on_progress(got, total.max(got));
    if total > 0 && got < total {
        return Err(format!("下载不完整：{got}/{total}"));
    }
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub fn unzip_to(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    let file = File::open(zip_path).map_err(|e| format!("打开压缩包失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 zip 失败：{e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取 zip 条目失败：{e}"))?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let out = dest_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| format!("创建目录失败：{e}"))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        let mut f = File::create(&out).map_err(|e| format!("写入解压文件失败：{e}"))?;
        std::io::copy(&mut entry, &mut f).map_err(|e| format!("解压写入失败：{e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    #[test]
    fn range_resume_appends_remaining_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(
                req.contains("range: bytes=5-") || req.contains("Range: bytes=5-"),
                "req={req}"
            );
            let body = b" world";
            write!(
                stream,
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        });
        let dir = std::env::temp_dir().join(format!("colanas-dl-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let dest = dir.join("part.bin");
        fs::write(&dest, b"hello").unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen = (0u64, 0u64);
        let ag = agent(10);
        download_file(
            &ag,
            &format!("http://{addr}/model.gguf"),
            &dest,
            "test-agent",
            &cancel,
            |got, total| seen = (got, total),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"hello world");
        assert_eq!(seen, (11, 11));
        let _ = fs::remove_dir_all(&dir);
    }
}
