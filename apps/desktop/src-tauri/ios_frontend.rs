use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::frontend_payload::bundled_mime_type;

pub struct StagedFrontend {
    pub bundled_paths: Vec<String>,
    pub bundled_bytes: u64,
}

fn is_bundled_payload(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| bundled_mime_type(name).is_some())
}

/// The URL path of a staged asset, `/`-separated on every host.
fn url_path(path: &Path) -> io::Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        let std::path::Component::Normal(part) = component else {
            return Err(io::Error::other(format!(
                "frontend asset path is not a plain relative path: {}",
                path.display()
            )));
        };
        let part = part.to_str().ok_or_else(|| {
            io::Error::other(format!(
                "frontend asset path is not UTF-8: {}",
                path.display()
            ))
        })?;
        if part.contains('\\') || part.chars().any(char::is_control) {
            return Err(io::Error::other(format!(
                "invalid bundled frontend asset path: {}",
                path.display()
            )));
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

fn files_under(root: &Path) -> io::Result<Vec<PathBuf>> {
    fn collect(root: &Path, directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                collect(root, &path, files)?;
            } else if kind.is_file() {
                files.push(path.strip_prefix(root).unwrap().to_owned());
            } else {
                return Err(io::Error::other(format!(
                    "frontend assets must be regular files: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    collect(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

fn sync_files(source: &Path, destination: &Path, files: &[PathBuf]) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for stale in files_under(destination)? {
        if files.binary_search(&stale).is_err() {
            fs::remove_file(destination.join(stale))?;
        }
    }
    for relative in files {
        let input = source.join(relative);
        let output = destination.join(relative);
        // Leave identical files untouched so Cargo and Xcode can reuse them.
        let contents = fs::read(&input)?;
        if fs::read(&output).ok().as_deref() != Some(contents.as_slice()) {
            if output.is_dir() {
                fs::remove_dir_all(&output)?;
            }
            fs::create_dir_all(output.parent().unwrap())?;
            fs::write(output, contents)?;
        }
    }
    Ok(())
}

pub fn write_if_changed(path: &Path, contents: &[u8]) -> io::Result<()> {
    if fs::read(path).ok().as_deref() != Some(contents) {
        fs::create_dir_all(
            path.parent()
                .ok_or_else(|| io::Error::other("missing parent"))?,
        )?;
        fs::write(path, contents)?;
    }
    Ok(())
}

/// Keep bulky payloads in the app bundle, outside the executable (iOS and desktop).
pub fn stage(source: &Path, embedded: &Path, resources: &Path) -> io::Result<StagedFrontend> {
    let files = files_under(source)?;
    let (bundled, frontend): (Vec<_>, Vec<_>) =
        files.into_iter().partition(|p| is_bundled_payload(p));
    let mut bundled_paths = Vec::with_capacity(bundled.len());
    let mut bundled_bytes = 0;
    for path in &bundled {
        bundled_paths.push(url_path(path)?);
        bundled_bytes += fs::metadata(source.join(path))?.len();
    }
    sync_files(source, resources, &bundled)?;
    sync_files(source, embedded, &frontend)?;
    Ok(StagedFrontend {
        bundled_paths,
        bundled_bytes,
    })
}

/// Whether a WHATWG URL parser reads `value` as an absolute URL, as `D:\out` with scheme `d`.
fn parses_as_url(value: &str) -> bool {
    value.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// The `build.frontendDist` value for a staged frontend directory.
///
/// Tauri tries `frontendDist` as a URL before a path. A Windows path such as `D:\…\out` is a
/// URL with scheme `d`, so Tauri would embed nothing and the window would open that path
/// (WebView2: ERR_FILE_NOT_FOUND). Canonical Windows paths are verbatim (`\\?\D:\…`), which is
/// not a URL.
pub fn frontend_dist(embedded: &Path) -> io::Result<String> {
    let path = fs::canonicalize(embedded)?;
    let value = path.to_str().ok_or_else(|| {
        io::Error::other(format!(
            "staged frontend path is not UTF-8: {}",
            path.display()
        ))
    })?;
    if parses_as_url(value) {
        return Err(io::Error::other(format!(
            "staged frontend path {value} would be read as a URL by Tauri, which then embeds no frontend"
        )));
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "flow-like-ios-frontend-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("out/craft/pdfcraft")).unwrap();
            Self(root)
        }
        fn stage(&self) -> StagedFrontend {
            stage(
                &self.0.join("out"),
                &self.0.join("embedded"),
                &self.0.join("resources"),
            )
            .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn separates_bundled_payloads_without_changing_urls_or_bytes() {
        let fixture = Fixture::new();
        let files = [
            ("_next/static/media/app.css", b"body{}".as_slice(), false),
            ("_next/static/media/inter.woff2", b"wOF2", true),
            ("craft/host.js", b"fetch('./c.wasm.gz.0')", false),
            ("craft/licenses/index.html", b"<html>", false),
            ("craft/licenses/krilla.tar.gz", b"\x1f\x8b", true),
            ("craft/pdfcraft/craft.wasm.gz.000", b"gzip chunk", true),
            ("craft/pdfcraft/craft.wasm.gz.001", b"second chunk", true),
            ("index.html", b"<html>app</html>", false),
            ("module.wasm", b"\0asm", true),
            ("module.wasm.gz", b"compressed wasm", true),
            ("module.wasm.map", b"source map", false),
            ("placeholder.png", b"\x89PNG", true),
        ];
        for (path, bytes, _) in files {
            let source = fixture.0.join("out").join(path);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(source, bytes).unwrap();
        }
        let staged = fixture.stage();
        let bundled: Vec<_> = files.iter().filter(|f| f.2).map(|f| f.0).collect();
        assert_eq!(staged.bundled_paths, bundled);
        assert_eq!(staged.bundled_bytes, 51);
        for (path, bytes, bundled) in files {
            let (kept, skipped) = if bundled {
                ("resources", "embedded")
            } else {
                ("embedded", "resources")
            };
            assert_eq!(fs::read(fixture.0.join(kept).join(path)).unwrap(), bytes);
            assert!(!fixture.0.join(skipped).join(path).exists(), "{path}");
        }
        assert!(fixture.0.join("out/module.wasm").exists());
    }

    #[test]
    fn refreshes_changed_assets_removes_stale_files_and_restores_deleted_resources() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("out/module.wasm"), b"old").unwrap();
        fs::write(fixture.0.join("out/old.html"), b"old").unwrap();
        fs::create_dir_all(fixture.0.join("out/route")).unwrap();
        fs::write(fixture.0.join("out/route/index.html"), b"old route").unwrap();
        fixture.stage();
        fs::remove_file(fixture.0.join("out/old.html")).unwrap();
        fs::remove_dir_all(fixture.0.join("out/route")).unwrap();
        fs::write(fixture.0.join("out/route"), b"new route").unwrap();
        fs::write(fixture.0.join("out/module.wasm"), b"new").unwrap();
        fs::write(fixture.0.join("resources/obsolete.wasm"), b"stale").unwrap();
        fixture.stage();
        assert_eq!(
            fs::read(fixture.0.join("resources/module.wasm")).unwrap(),
            b"new"
        );
        assert!(!fixture.0.join("resources/obsolete.wasm").exists());
        assert!(!fixture.0.join("embedded/old.html").exists());
        assert_eq!(
            fs::read(fixture.0.join("embedded/route")).unwrap(),
            b"new route"
        );
        let modified = fs::metadata(fixture.0.join("embedded"))
            .unwrap()
            .modified()
            .unwrap();
        fixture.stage();
        assert_eq!(
            fs::metadata(fixture.0.join("embedded"))
                .unwrap()
                .modified()
                .unwrap(),
            modified
        );
        fs::remove_dir_all(fixture.0.join("resources")).unwrap();
        fixture.stage();
        assert!(fixture.0.join("resources/module.wasm").exists());
    }

    #[test]
    fn frontend_dist_is_never_read_as_a_url() {
        for value in [
            r"D:\a\flow-like\target\release\build\desktop\out\frontend-embedded",
            "C:/target/out/frontend-embedded",
            "file:///target/out",
            "https://app.example/out",
        ] {
            assert!(parses_as_url(value), "{value}");
        }
        for value in [
            r"\\?\D:\a\flow-like\target\release\build\desktop\out\frontend-embedded",
            r"\\?\UNC\server\share\out",
            "/Users/dev/target/release/build/desktop/out/frontend-embedded",
            "/Volumes/Build Disk/a:b/out",
            "assets/frontend-embedded",
        ] {
            assert!(!parses_as_url(value), "{value}");
        }
        let fixture = Fixture::new();
        fixture.stage();
        let dist = frontend_dist(&fixture.0.join("embedded")).unwrap();
        assert!(Path::new(&dist).is_absolute(), "{dist}");
        assert!(!parses_as_url(&dist), "{dist}");
    }
}
