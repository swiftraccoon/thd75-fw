// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Verify the release directory contains exactly the source-only Python wheel and sdist with the approved layout.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const DIST_NAME: &str = "thd75_fw";
const USAGE: &str = "usage: check_dist <dist-dir> <version>";
const SDIST_DOCS: &[&str] = &[
    "docs/FLASHING.md",
    "docs/FORMAT.md",
    "docs/LEGAL.md",
    "docs/PATCH_FORMAT.md",
    "docs/USAGE.md",
];
const SDIST_LOADERS: &[&str] = &[
    "loaders/README.md",
    "loaders/ghidra_thd75.py",
    "loaders/ida_thd75.py",
];

#[derive(Clone, Copy, Debug)]
enum Archive {
    Wheel,
    Sdist,
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let (Some(dist), Some(version), None) = (args.next(), args.next(), args.next()) else {
        return Err(USAGE.into());
    };
    let version = version.to_str().ok_or("version is not UTF-8")?;
    let dist = Path::new(&dist);
    let [wheel, sdist] = expected_names(version);
    let mut expected = [wheel.clone(), sdist.clone()];
    expected.sort();
    check_dist_names(dist, &expected)?;
    check_archive(&dist.join(&wheel), Archive::Wheel, version)?;
    check_archive(&dist.join(&sdist), Archive::Sdist, version)?;
    println!("verified {wheel} and {sdist}");
    Ok(())
}

fn expected_names(version: &str) -> [String; 2] {
    [
        format!("{DIST_NAME}-{version}-py3-none-any.whl"),
        format!("{DIST_NAME}-{version}.tar.gz"),
    ]
}

fn check_dist_names(dist: &Path, expected: &[String]) -> Result<()> {
    let mut names = dist_names(dist)?;
    names.sort();
    if names.as_slice() != expected {
        return Err(format!("dist contains {names:?} instead of {expected:?}").into());
    }
    Ok(())
}

fn dist_names(dist: &Path) -> Result<Vec<String>> {
    fs::read_dir(dist)?
        .map(|entry| {
            let entry = entry?;
            let name = entry.file_name();
            if !entry.file_type()?.is_file() {
                return Err(format!("non-file dist entry {}", name.to_string_lossy()).into());
            }
            Ok(name.into_string().map_err(|_| "non-UTF-8 dist entry")?)
        })
        .collect()
}

fn check_archive(path: &Path, kind: Archive, version: &str) -> Result<()> {
    let path_str = path.to_str().ok_or("archive path is not UTF-8")?;
    let names = bsdtar(&["-tf", path_str])?;
    let verbose = bsdtar(&["-tvf", path_str])?;
    let mut entries: Vec<&str> = std::str::from_utf8(&names)?.lines().collect();
    let lines: Vec<&str> = std::str::from_utf8(&verbose)?.lines().collect();
    if entries.len() != lines.len() || lines.iter().any(|line| !line.starts_with('-')) {
        return Err(format!("{} has non-regular or inconsistent entries", path.display()).into());
    }
    for name in &entries {
        validate_name(name, kind, version)?;
    }
    entries.sort_unstable();
    let count = entries.len();
    entries.dedup();
    if entries.len() != count {
        return Err(format!("{} contains duplicate paths", path.display()).into());
    }
    for required in required_paths(kind, version) {
        if entries.binary_search(&required.as_str()).is_err() {
            return Err(format!("{} is missing {required}", path.display()).into());
        }
    }
    let bytes = bsdtar(&["-xOf", path_str])?;
    if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
        return Err(format!("{} contains binary data", path.display()).into());
    }
    if matches!(kind, Archive::Wheel) {
        let member = format!("{DIST_NAME}-{version}.dist-info/WHEEL");
        let wheel_bytes = bsdtar(&["-xOf", path_str, &member])?;
        let text = std::str::from_utf8(&wheel_bytes)?;
        if !wheel_is_pure(text) {
            return Err(format!("{} is not a pure py3-none-any wheel", path.display()).into());
        }
    }
    Ok(())
}

fn wheel_is_pure(text: &str) -> bool {
    let mut root = false;
    let mut tag = false;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Root-Is-Purelib:") {
            if value.trim() != "true" {
                return false;
            }
            root = true;
        } else if let Some(value) = line.strip_prefix("Tag:") {
            if value.trim() != "py3-none-any" {
                return false;
            }
            tag = true;
        }
    }
    root && tag
}

fn required_paths(kind: Archive, version: &str) -> Vec<String> {
    let root = format!("{DIST_NAME}-{version}");
    match kind {
        Archive::Wheel => vec![
            format!("{DIST_NAME}/__init__.py"),
            format!("{DIST_NAME}/py.typed"),
            format!("{root}.dist-info/METADATA"),
            format!("{root}.dist-info/WHEEL"),
            format!("{root}.dist-info/RECORD"),
            format!("{root}.dist-info/entry_points.txt"),
            format!("{root}.dist-info/licenses/LICENSE"),
        ],
        Archive::Sdist => vec![
            format!("{root}/PKG-INFO"),
            format!("{root}/README.md"),
            format!("{root}/LICENSE"),
            format!("{root}/pyproject.toml"),
            format!("{root}/src/thd75_fw/__init__.py"),
            format!("{root}/src/thd75_fw/py.typed"),
        ],
    }
}

fn validate_name(name: &str, kind: Archive, version: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!("invalid archive path {name:?}").into());
    }
    let root = format!("{DIST_NAME}-{version}");
    let gitignore = format!("{root}/.gitignore");
    if name.split('/').any(|part| {
        part.is_empty()
            || part == "."
            || part == ".."
            || part == "__pycache__"
            || (part.starts_with('.') && !(matches!(kind, Archive::Sdist) && name == gitignore))
    }) {
        return Err(format!("suspicious archive path {name:?}").into());
    }
    let allowed = match kind {
        Archive::Wheel => {
            name.strip_prefix(&format!("{DIST_NAME}/"))
                .is_some_and(package_path)
                || name
                    .strip_prefix(&format!("{root}.dist-info/"))
                    .is_some_and(|rest| {
                        matches!(
                            rest,
                            "METADATA"
                                | "WHEEL"
                                | "RECORD"
                                | "entry_points.txt"
                                | "licenses/LICENSE"
                        )
                    })
        }
        Archive::Sdist => name
            .strip_prefix(&format!("{root}/"))
            .is_some_and(sdist_path),
    };
    if allowed {
        Ok(())
    } else {
        Err(format!("unexpected archive path {name}").into())
    }
}

fn package_path(path: &str) -> bool {
    if path == "py.typed" || path == "patches/README.md" {
        return true;
    }
    let (dir, file) = match path.split_once('/') {
        Some((dir, file)) => (Some(dir), file),
        None => (None, path),
    };
    if file.contains('/') {
        return false;
    }
    match dir {
        None | Some("flash" | "theme") => extension_is(file, "py"),
        Some("patches") => extension_is(file, "toml"),
        Some(_) => false,
    }
}

fn extension_is(path: &str, ext: &str) -> bool {
    Path::new(path).extension().and_then(|value| value.to_str()) == Some(ext)
}

fn sdist_path(path: &str) -> bool {
    matches!(
        path,
        ".gitignore" | "CHANGELOG.md" | "LICENSE" | "PKG-INFO" | "README.md" | "pyproject.toml"
    ) || SDIST_DOCS.contains(&path)
        || SDIST_LOADERS.contains(&path)
        || path.strip_prefix("src/thd75_fw/").is_some_and(package_path)
        || (path.starts_with("tests/") && extension_is(path, "py"))
}

fn bsdtar(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("bsdtar").args(args).output()?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "bsdtar {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn accepts_expected_paths() -> Result<()> {
        for (name, kind) in [
            ("thd75_fw/__init__.py", Archive::Wheel),
            ("thd75_fw/py.typed", Archive::Wheel),
            ("thd75_fw/flash/foo.py", Archive::Wheel),
            ("thd75_fw/theme/foo.py", Archive::Wheel),
            ("thd75_fw/patches/README.md", Archive::Wheel),
            ("thd75_fw/patches/foo.toml", Archive::Wheel),
            ("thd75_fw-0.3.2.dist-info/WHEEL", Archive::Wheel),
            ("thd75_fw-0.3.2.dist-info/licenses/LICENSE", Archive::Wheel),
            ("thd75_fw-0.3.2/.gitignore", Archive::Sdist),
            ("thd75_fw-0.3.2/CHANGELOG.md", Archive::Sdist),
            ("thd75_fw-0.3.2/LICENSE", Archive::Sdist),
            ("thd75_fw-0.3.2/PKG-INFO", Archive::Sdist),
            ("thd75_fw-0.3.2/README.md", Archive::Sdist),
            ("thd75_fw-0.3.2/pyproject.toml", Archive::Sdist),
            ("thd75_fw-0.3.2/docs/USAGE.md", Archive::Sdist),
            ("thd75_fw-0.3.2/loaders/README.md", Archive::Sdist),
            ("thd75_fw-0.3.2/loaders/ida_thd75.py", Archive::Sdist),
            ("thd75_fw-0.3.2/src/thd75_fw/__init__.py", Archive::Sdist),
            ("thd75_fw-0.3.2/src/thd75_fw/py.typed", Archive::Sdist),
            (
                "thd75_fw-0.3.2/src/thd75_fw/patches/README.md",
                Archive::Sdist,
            ),
            (
                "thd75_fw-0.3.2/src/thd75_fw/patches/foo.toml",
                Archive::Sdist,
            ),
            ("thd75_fw-0.3.2/src/thd75_fw/flash/foo.py", Archive::Sdist),
            ("thd75_fw-0.3.2/src/thd75_fw/theme/foo.py", Archive::Sdist),
            ("thd75_fw-0.3.2/tests/test_cli.py", Archive::Sdist),
            (
                "thd75_fw-0.3.2/tests/fixtures/mock_radio.py",
                Archive::Sdist,
            ),
        ] {
            validate_name(name, kind, "0.3.2")?;
        }
        Ok(())
    }

    #[test]
    fn rejects_suspicious_paths() -> Result<()> {
        for (name, kind) in [
            ("thd75_fw/__init__.py", Archive::Wheel),
            ("thd75_fw-0.3.2.dist-info/WHEEL", Archive::Wheel),
            ("thd75_fw-0.3.2/PKG-INFO", Archive::Sdist),
            ("thd75_fw-0.3.2/docs/USAGE.md", Archive::Sdist),
            ("thd75_fw-0.3.2/loaders/ida_thd75.py", Archive::Sdist),
            (
                "thd75_fw-0.3.2/src/thd75_fw/patches/README.md",
                Archive::Sdist,
            ),
            ("thd75_fw-0.3.2/tests/test_cli.py", Archive::Sdist),
        ] {
            validate_name(name, kind, "0.3.2")?;
        }
        for name in [
            "thd75_fw-0.3.2/../evil.py",
            "thd75_fw-0.3.2/./evil.py",
            "thd75_fw-0.3.2/tests//evil.py",
            "thd75_fw-0.3.2/tests/__pycache__/evil.py",
            "thd75_fw-0.3.2/tests/.hidden.py",
            "thd75_fw-0.3.2/.gitignore/foo.py",
            "thd75_fw-0.3.2/tests/.gitignore/foo.py",
            "thd75_fw-0.3.2/src/thd75_fw/.hidden/foo.py",
            "thd75_fw-0.3.2/emulator/README.md",
            "thd75_fw-0.3.2/docs/EXTRA.md",
            "thd75_fw-0.3.2/docs/images/emulator.png",
            "thd75_fw-0.3.2/loaders/extra.py",
            "thd75_fw-0.3.2/src/thd75_fw/README.md",
            "thd75_fw-0.3.2/src/thd75_fw/emulator/foo.py",
            "thd75_fw-0.3.2/src/thd75_fw/flash/sub/foo.py",
            "thd75_fw-0.3.2/src/thd75_fw/patches/extra.md",
            "thd75_fw-0.3.2/src/thd75_fw/patches/sub/foo.toml",
            "thd75_fw-0.3.2/tests/fixtures/data.bin",
        ] {
            assert!(
                validate_name(name, Archive::Sdist, "0.3.2").is_err(),
                "sdist path must be rejected: {name}"
            );
        }
        for name in [
            "thd75_fw/emulator.pyc",
            "thd75_fw/README.md",
            "thd75_fw/emulator/foo.py",
            "thd75_fw/flash/foo.toml",
            "thd75_fw/patches/extra.md",
            "thd75_fw/patches/foo.py",
            "thd75_fw-0.3.2.dist-info/extra.txt",
            "thd75_fw-0.3.2.dist-info/licenses/OTHER",
        ] {
            assert!(
                validate_name(name, Archive::Wheel, "0.3.2").is_err(),
                "wheel path must be rejected: {name}"
            );
        }
        Ok(())
    }

    #[test]
    fn wheel_metadata_requires_exact_pure_values() -> Result<()> {
        validate_name("thd75_fw-0.3.2.dist-info/WHEEL", Archive::Wheel, "0.3.2")?;
        assert!(
            wheel_is_pure("Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n"),
            "exact pure WHEEL must pass"
        );
        assert!(
            !wheel_is_pure("Root-Is-Purelib: true\nRoot-Is-Purelib: false\nTag: py3-none-any\n"),
            "contradictory Root-Is-Purelib must fail"
        );
        assert!(
            !wheel_is_pure("Root-Is-Purelib: true\nTag: py3-none-any\nTag: py2-none-any\n"),
            "contradictory Tag must fail"
        );
        assert!(
            !wheel_is_pure("Root-Is-Purelib: true\nTag: py2-none-any\n"),
            "unapproved Tag must fail"
        );
        assert!(
            !wheel_is_pure("Root-Is-Purelib: false\nTag: py3-none-any\n"),
            "non-pure Root-Is-Purelib must fail"
        );
        assert!(
            !wheel_is_pure("Root-Is-Purelib: true\n"),
            "missing Tag must fail"
        );
        assert!(
            !wheel_is_pure("Tag: py3-none-any\n"),
            "missing Root-Is-Purelib must fail"
        );
        Ok(())
    }

    #[test]
    fn dist_directory_requires_exact_files() -> Result<()> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = env::temp_dir().join(format!("thd75-check-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("thd75_fw-0.3.2-py3-none-any.whl"), b"")?;
        fs::write(dir.join("thd75_fw-0.3.2.tar.gz"), b"")?;
        let mut expected = expected_names("0.3.2");
        expected.sort();
        check_dist_names(&dir, &expected)?;
        fs::write(dir.join("thd75-emu"), b"")?;
        assert!(
            check_dist_names(&dir, &expected).is_err(),
            "extra dist file must fail"
        );
        fs::remove_file(dir.join("thd75-emu"))?;
        fs::remove_file(dir.join("thd75_fw-0.3.2.tar.gz"))?;
        assert!(
            check_dist_names(&dir, &expected).is_err(),
            "missing dist file must fail"
        );
        fs::create_dir(dir.join("thd75_fw-0.3.2.tar.gz"))?;
        assert!(
            check_dist_names(&dir, &expected).is_err(),
            "non-file dist entry must fail"
        );
        fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
