use lanclip_core::ClipboardData;
use lanclip_platform::clipboard;
use std::{fs, path::PathBuf, thread, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut backend = clipboard::create().map_err(std::io::Error::other)?;
    let original = backend.snapshot().map_err(std::io::Error::other)?;
    let text = "LanClip probe: 你好, emoji 🚀, line 1\nline 2";
    let seq = backend.write_text(text).map_err(std::io::Error::other)?;
    thread::sleep(Duration::from_millis(120));
    let after_text = backend.snapshot().map_err(std::io::Error::other)?;
    println!(
        "text seq={seq} snapshot seq={} sensitive={} data={:?}",
        after_text.sequence,
        after_text.sensitive,
        after_text.data.as_ref().map(|d| match d {
            ClipboardData::Text(t) => format!("text({} chars)", t.chars().count()),
            ClipboardData::Files(f) => format!("files({})", f.len()),
        })
    );
    assert!(matches!(after_text.data, Some(ClipboardData::Text(ref t)) if t == text));
    let dir = std::env::temp_dir().join(format!("lanclip-clipboard-probe-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let a = dir.join("hello 你好.txt");
    let b = dir.join("second.bin");
    fs::write(&a, b"hello")?;
    fs::write(&b, [0u8, 1, 2, 3])?;
    backend
        .write_files(&[a.clone(), b.clone()])
        .map_err(std::io::Error::other)?;
    thread::sleep(Duration::from_millis(150));
    let after_files = backend.snapshot().map_err(std::io::Error::other)?;
    println!("files data={:?}", after_files.data);
    match &after_files.data {
        Some(ClipboardData::Files(paths)) => {
            assert!(paths.iter().any(|p| p == &a.to_string_lossy()));
            assert!(paths.iter().any(|p| p == &b.to_string_lossy()));
        }
        other => return Err(format!("expected file URLs, got {other:?}").into()),
    }
    let _ = fs::remove_dir_all(&dir);
    match original.data {
        Some(ClipboardData::Text(value)) => {
            backend.write_text(&value).map_err(std::io::Error::other)?;
        }
        Some(ClipboardData::Files(paths)) => {
            let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
            backend.write_files(&paths).map_err(std::io::Error::other)?;
        }
        None => {}
    }
    println!("clipboard probe passed");
    Ok(())
}
