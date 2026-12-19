//! Read-only assertions for an isolated Vulkan launch. Use fresh logs per trial.
use std::{
    env, fs,
    io::{self, BufRead, BufReader},
    path::Path,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn caches(dir: &Path, game: bool, result: &mut Vec<(String, u64)>) -> io::Result<()> {
    if !dir.try_exists()? || dir.symlink_metadata()?.is_symlink() {
        return Ok(());
    }
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        let name = item.file_name().to_string_lossy().to_lowercase();
        if kind.is_dir() && !game {
            caches(&item.path(), false, result)?;
        }
        if kind.is_file() && (!game || name.contains("cache") && name.contains("vk")) {
            result.push((
                item.path().to_string_lossy().into_owned(),
                item.metadata()?.len(),
            ));
        }
    }
    Ok(())
}
fn matches_cache(files: &[(String, u64)], warm: bool) -> bool {
    if warm {
        files
            .iter()
            .any(|(f, _)| f.to_ascii_lowercase().ends_with(".toc"))
    } else {
        files.is_empty()
    }
}
fn start(home: &Path, warm: bool) -> Result<()> {
    if !home.is_dir() {
        return Err("Missing isolated home".into());
    }
    let mut files = vec![];
    for (dir, game) in [
        ("AppData/Local/Larian Studios/Baldur's Gate 3", true),
        ("AppData/Local/NVIDIA/GLCache", false),
        ("AppData/LocalLow/NVIDIA/PerDriverVersion/GLCache", false),
    ] {
        caches(&home.join(dir), game, &mut files)?;
    }
    files.sort();
    for (name, size) in &files {
        println!("{size} {}", Path::new(name).strip_prefix(home)?.display());
    }
    if !matches_cache(&files, warm) {
        return Err("Unexpected initial Vulkan cache".into());
    }
    Ok(())
}
fn exit(bin: &Path, code: i64) -> Result<()> {
    if code != 0 {
        return Err(format!("Non-zero exit code {code}").into());
    }
    let mut menu = false;
    for item in fs::read_dir(bin)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("crashdump") && name.ends_with(".dmp") {
            return Err("Crash dump present".into());
        }
        if !name.ends_with(".log") || !(name.starts_with("gold") || name.starts_with("network")) {
            continue;
        }
        for line in BufReader::new(fs::File::open(item.path())?).split(b'\n') {
            let bytes = line?;
            let text = String::from_utf8_lossy(&bytes);
            if text.contains("DEVICE_LOST") {
                return Err("Vulkan device lost".into());
            }
            if name.starts_with("network")
                && text.contains("CLIENT STATE SWAP - from: StopLoading, to: Menu")
            {
                menu = true;
            }
        }
    }
    if !menu {
        return Err("No transition to Menu".into());
    }
    Ok(())
}
fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [kind, home] if kind == "cold" || kind == "warm" => start(Path::new(home), kind == "warm"),
        [kind, bin, code] if kind == "exit" => exit(Path::new(bin), code.parse()?),
        _ => Err("Expected cold|warm <isolated home> or exit <isolated bin> <code>".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warm_requires_a_table_of_contents() {
        assert!(matches_cache(&[], false));
        let data = [("cache".to_owned(), 22)];
        assert!(!matches_cache(&data, true) && !matches_cache(&data, false));
        assert!(matches_cache(&[("a.toc".to_owned(), 44)], true));
    }
}
