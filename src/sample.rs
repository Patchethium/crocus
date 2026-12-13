//! Debug-only sample. Nothing runs at build time or for an explicit input.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
};

const URL: &str =
    "https://download.blender.org/demo/movies/BBB/bbb_sunflower_1080p_30fps_normal.mp4.zip";
const ENTRY: &str = "bbb_sunflower_1080p_30fps_normal.mp4";
const MOVIE_BYTES: u64 = 276_134_947;

pub fn movie() -> io::Result<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/samples");
    cached(&dir, fetch)
}

fn cached(
    dir: &Path,
    download: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let movie = dir.join("Big Buck Bunny.mp4");
    let complete =
        |path: &Path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == MOVIE_BYTES);
    if complete(&movie) {
        return Ok(movie);
    }
    fs::create_dir_all(dir)?;
    // Only publish after unzip has verified the archive CRC and size. Concurrent
    // launches never see a partial movie, even if a download is interrupted.
    let work = dir.join(format!("download-{}", std::process::id()));
    fs::create_dir(&work)?;
    let temp = work.join("video.mp4");
    let archive = work.join("video.zip");
    let result = download(&archive, &temp).and_then(|()| {
        if !complete(&temp) {
            return Err(io::Error::other("Incomplete Big Buck Bunny download"));
        }
        if !complete(&movie) {
            fs::rename(&temp, &movie)?;
        }
        Ok(movie)
    });
    let _ = fs::remove_file(archive);
    let _ = fs::remove_file(temp);
    let _ = fs::remove_dir(work);
    result
}

fn fetch(archive: &Path, temp: &Path) -> io::Result<()> {
    let status = Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--retry",
            "2",
            "--connect-timeout",
            "15",
            "--max-time",
            "600",
            "--output",
        ])
        .arg(archive)
        .arg(URL)
        .status()
        .map_err(|e| io::Error::other(format!("Cannot run curl: {e}")))?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "Big Buck Bunny download failed ({status})"
        )));
    }
    let status = Command::new("unzip")
        .arg("-p")
        .arg(archive)
        .arg(ENTRY)
        .stdout(File::create_new(temp)?)
        .status()
        .map_err(|e| io::Error::other(format!("Cannot run unzip: {e}")))?;
    if !status.success() {
        return Err(io::Error::other("Could not extract Big Buck Bunny"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_download_can_retry_and_cache_hits_do_not_download() {
        let dir = std::env::temp_dir().join(format!("crocus-cache-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert!(cached(&dir, |_, p| fs::write(p, b"partial")).is_err());
        let movie = cached(&dir, |_, p| File::create_new(p)?.set_len(MOVIE_BYTES)).unwrap();
        assert_eq!(
            cached(&dir, |_, _| panic!("unexpected network access")).unwrap(),
            movie
        );
        fs::remove_file(movie).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
