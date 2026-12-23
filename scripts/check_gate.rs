// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Repository policy checks over tracked and new non-ignored files.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str;

type GateResult<T> = Result<T, Box<dyn std::error::Error>>;

const ARM_UNSAFE: &[FileAllow] = &[
    FileAllow {
        path: "firmware/dumper-omap/src/registers.rs",
        tokens: 2,
        suppressions: &[
            SuppressionAllow {
                symbol: "read",
                kind: "expect",
                reason: "MMIO loads require a volatile pointer read.",
            },
            SuppressionAllow {
                symbol: "write",
                kind: "expect",
                reason: "MMIO stores require a volatile pointer write.",
            },
        ],
    },
    FileAllow {
        path: "firmware/dumper/src/header.rs",
        tokens: 1,
        suppressions: &[SuppressionAllow {
            symbol: "HEADER",
            kind: "expect",
            reason: "linker.ld places this packed metadata block at 0x40..0x100 immediately after __vector_table.",
        }],
    },
    FileAllow {
        path: "firmware/dumper/src/start.rs",
        tokens: 0,
        suppressions: &[SuppressionAllow {
            symbol: "global_asm!",
            kind: "inner_expect",
            reason: "ARM startup assembly initializes banked stacks and clears the linker-defined BSS before entering Rust.",
        }],
    },
];

#[derive(Debug, Clone, Copy)]
struct FileAllow {
    path: &'static str,
    tokens: usize,
    suppressions: &'static [SuppressionAllow],
}

#[derive(Debug, Clone, Copy)]
struct SuppressionAllow {
    symbol: &'static str,
    kind: &'static str,
    reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Suppression {
    line: usize,
    kind: String,
    reason: Option<String>,
    symbol: Option<String>,
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> GateResult<Self> {
        let base = env::temp_dir();
        let mut counter = 0_u32;
        loop {
            let path = base.join(format!("{prefix}-{}-{counter}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    counter += 1;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _cleanup = fs::remove_dir_all(&self.path);
    }
}

fn main() -> GateResult<()> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| String::from("all"));
    let root = match args.next() {
        Some(value) => PathBuf::from(value),
        None => env::current_dir()?,
    };
    if args.next().is_some() {
        return Err(String::from(
            "usage: check_gate [config|unsafe|punctuation|toml|locks|all] [root]",
        )
        .into());
    }
    match command.as_str() {
        "config" => check_config(&root),
        "unsafe" => check_unsafe(&root),
        "punctuation" => check_punctuation(&root),
        "toml" => check_toml(&root),
        "locks" => check_locks(&root),
        "all" => {
            check_config(&root)?;
            check_unsafe(&root)?;
            check_punctuation(&root)?;
            check_toml(&root)?;
            check_locks(&root)
        }
        other => Err(format!("unknown check_gate command: {other}").into()),
    }
}

fn git_files(root: &Path) -> GateResult<Vec<String>> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let mut files = Vec::new();
    for part in output.stdout.split(|byte| *byte == 0) {
        if part.is_empty() {
            continue;
        }
        files.push(str::from_utf8(part)?.to_string());
    }
    files.sort();
    Ok(files)
}

fn is_tracked(root: &Path, relative: &str) -> GateResult<bool> {
    let status = Command::new("git")
        .args(["ls-files", "--error-unmatch", "--", relative])
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(status.success())
}

fn repo_path(root: &Path, relative: &str) -> GateResult<PathBuf> {
    let path = root.join(relative);
    if !path.exists() {
        return Ok(path);
    }
    let canonical_root = root.canonicalize()?;
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(&canonical_root) {
        return Err(format!("symlink escapes repository: {relative}").into());
    }
    Ok(path)
}

fn read_text(root: &Path, relative: &str) -> GateResult<String> {
    let path = repo_path(root, relative)?;
    Ok(fs::read_to_string(path)?)
}

fn config_value(root: &Path, relative: &str, key: &str) -> GateResult<String> {
    let text = read_text(root, relative)?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(key)
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            return Ok(value.trim().trim_matches('"').to_string());
        }
    }
    Err(format!("config: {relative} missing {key}").into())
}

fn expect_config(root: &Path, relative: &str, key: &str, expected: &str) -> GateResult<()> {
    let actual = config_value(root, relative, key)?;
    if actual != expected {
        return Err(format!("config: {relative} {key} must be {expected}, found {actual}").into());
    }
    Ok(())
}

fn check_config(root: &Path) -> GateResult<()> {
    let exact = [
        ("emulator/rust-toolchain.toml", "channel", "1.99.1"),
        (
            "emulator/rust-toolchain.toml",
            "components",
            "[\"clippy\", \"rustfmt\", \"llvm-tools-preview\"]",
        ),
        ("emulator/Cargo.toml", "rust-version", "1.99"),
        ("emulator/Cargo.toml", "unsafe_code", "forbid"),
        (
            "firmware/rust-toolchain.toml",
            "channel",
            "nightly-2026-11-08",
        ),
        (
            "firmware/rust-toolchain.toml",
            "components",
            "[\"rust-src\", \"llvm-tools-preview\", \"clippy\", \"rustfmt\"]",
        ),
        ("firmware/Cargo.toml", "rust-version", "1.99"),
        ("firmware/Cargo.toml", "unsafe_code", "deny"),
    ];
    for (relative, key, expected) in exact {
        expect_config(root, relative, key, expected)?;
    }
    println!("config: OK");
    Ok(())
}

fn check_punctuation(root: &Path) -> GateResult<()> {
    let mut hits = Vec::new();
    for relative in git_files(root)? {
        let path = root.join(&relative);
        if !path.is_file() {
            continue;
        }
        let path = repo_path(root, &relative)?;
        let bytes = fs::read(&path)?;
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        for (line_number, line) in text.lines().enumerate() {
            if line.contains('\u{2014}') {
                hits.push(format!(
                    "{relative}:{}: {}",
                    line_number + 1,
                    line.trim_end()
                ));
            }
        }
    }
    if hits.is_empty() {
        println!("punctuation: OK");
        return Ok(());
    }
    for hit in &hits {
        println!("{hit}");
    }
    Err(format!("punctuation: {} line(s) contain U+2014", hits.len()).into())
}

fn check_toml(root: &Path) -> GateResult<()> {
    let files: Vec<String> = git_files(root)?
        .into_iter()
        .filter(|file| Path::new(file).extension() == Some(OsStr::new("toml")))
        .collect();
    if files.is_empty() {
        println!("toml: OK");
        return Ok(());
    }
    let status = Command::new("taplo")
        .args(["fmt", "--check", "--config", ".taplo.toml"])
        .args(&files)
        .current_dir(root)
        .status()?;
    if !status.success() {
        return Err(format!("toml: taplo fmt --check failed with {status}").into());
    }
    println!("toml: OK ({} files)", files.len());
    Ok(())
}

fn raw_string_start(chars: &[char], index: usize) -> Option<(usize, usize)> {
    let mut cursor = index;
    if matches!(chars.get(cursor), Some(&('b' | 'c'))) {
        cursor += 1;
    }
    if chars.get(cursor) != Some(&'r') {
        return None;
    }
    cursor += 1;
    let mut hashes = 0_usize;
    while chars.get(cursor) == Some(&'#') {
        hashes += 1;
        cursor += 1;
    }
    (chars.get(cursor) == Some(&'"')).then_some((cursor + 1 - index, hashes))
}

fn raw_string_closes(chars: &[char], after_quote: usize, hashes: usize) -> bool {
    for offset in 0..hashes {
        if chars.get(after_quote + offset) != Some(&'#') {
            return false;
        }
    }
    true
}

fn starts_char_literal(chars: &[char], index: usize) -> bool {
    if chars.get(index) != Some(&'\'') {
        return false;
    }
    if chars.get(index + 1) == Some(&'\\') {
        return true;
    }
    chars.get(index + 2) == Some(&'\'')
}

#[expect(
    clippy::too_many_lines,
    reason = "One pass over comments, strings and characters keeps line numbers stable."
)]
fn strip_non_code(text: &str, keep_strings: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0_usize;
    while let Some(&ch) = chars.get(index) {
        if ch == '/' && chars.get(index + 1) == Some(&'/') {
            while let Some(&current) = chars.get(index) {
                if current == '\n' {
                    break;
                }
                out.push(' ');
                index += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(index + 1) == Some(&'*') {
            let mut depth = 1_usize;
            out.push(' ');
            out.push(' ');
            index += 2;
            while let Some(&current) = chars.get(index) {
                if current == '/' && chars.get(index + 1) == Some(&'*') {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    index += 2;
                } else if current == '*' && chars.get(index + 1) == Some(&'/') {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    index += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(if current == '\n' { '\n' } else { ' ' });
                    index += 1;
                }
            }
            continue;
        }
        if let Some((prefix_len, hashes)) = raw_string_start(&chars, index) {
            let end = index + prefix_len;
            while index < end {
                let current = chars.get(index).copied().unwrap_or(' ');
                out.push(if keep_strings { current } else { ' ' });
                index += 1;
            }
            while let Some(&current) = chars.get(index) {
                if current == '"' && raw_string_closes(&chars, index + 1, hashes) {
                    for _ in 0..=hashes {
                        let quote = chars.get(index).copied().unwrap_or(' ');
                        out.push(if keep_strings { quote } else { ' ' });
                        index += 1;
                    }
                    break;
                }
                out.push(if keep_strings {
                    current
                } else if current == '\n' {
                    '\n'
                } else {
                    ' '
                });
                index += 1;
            }
            continue;
        }
        let string_prefix =
            ch == '"' || ((ch == 'b' || ch == 'c') && chars.get(index + 1) == Some(&'"'));
        if string_prefix {
            if ch != '"' {
                out.push(if keep_strings { ch } else { ' ' });
                index += 1;
            }
            let quote = chars.get(index).copied().unwrap_or(' ');
            out.push(if keep_strings { quote } else { ' ' });
            index += 1;
            while let Some(&current) = chars.get(index) {
                if current == '\\' {
                    out.push(if keep_strings { current } else { ' ' });
                    index += 1;
                    if let Some(&escaped) = chars.get(index) {
                        out.push(if keep_strings {
                            escaped
                        } else if escaped == '\n' {
                            '\n'
                        } else {
                            ' '
                        });
                        index += 1;
                    }
                    continue;
                }
                out.push(if keep_strings {
                    current
                } else if current == '\n' {
                    '\n'
                } else {
                    ' '
                });
                index += 1;
                if current == '"' {
                    break;
                }
            }
            continue;
        }
        if ch == '\'' && starts_char_literal(&chars, index) {
            out.push(if keep_strings { ch } else { ' ' });
            index += 1;
            while let Some(&current) = chars.get(index) {
                if current == '\\' {
                    out.push(if keep_strings { current } else { ' ' });
                    index += 1;
                    if let Some(&escaped) = chars.get(index) {
                        out.push(if keep_strings { escaped } else { ' ' });
                        index += 1;
                    }
                    continue;
                }
                out.push(if keep_strings { current } else { ' ' });
                index += 1;
                if current == '\'' {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
        index += 1;
    }
    out
}

fn find_suppressions(text: &str) -> Vec<Suppression> {
    let stripped = strip_non_code(text, true);
    let lines: Vec<&str> = stripped.lines().collect();
    let mut suppressions = Vec::new();
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        let trimmed = line.trim();
        if !(trimmed.starts_with("#[") || trimmed.starts_with("#![")) {
            index += 1;
            continue;
        }
        let start = index;
        let mut attribute = String::new();
        let mut end = index;
        while let Some(current) = lines.get(end) {
            attribute.push_str(current);
            attribute.push(' ');
            if current.trim_end().ends_with(")]") {
                break;
            }
            end += 1;
        }
        let code = strip_non_code(&attribute, false);
        if code.contains("unsafe_code") && (code.contains("expect(") || code.contains("allow(")) {
            let kind = if code.trim_start().starts_with("#![") {
                if code.contains("expect(") {
                    "inner_expect"
                } else {
                    "inner_allow"
                }
            } else if code.contains("expect(") {
                "expect"
            } else {
                "allow"
            };
            suppressions.push(Suppression {
                line: start + 1,
                kind: String::from(kind),
                reason: extract_reason(&attribute),
                symbol: find_symbol(&lines, end + 1),
            });
        }
        index = end + 1;
    }
    suppressions
}

fn extract_reason(attribute: &str) -> Option<String> {
    let (_, rest) = attribute.split_once("reason")?;
    let (_, rest) = rest.split_once('=')?;
    let (_, rest) = rest.split_once('"')?;
    let (reason, _) = rest.split_once('"')?;
    Some(reason.to_string())
}

fn leading_ident(text: &str) -> Option<String> {
    let name: String = text
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

fn find_symbol(lines: &[&str], start: usize) -> Option<String> {
    let mut index = start;
    while let Some(line) = lines.get(index) {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with("#[")
            || trimmed.starts_with("#![")
        {
            index += 1;
            continue;
        }
        if trimmed.contains("global_asm!") {
            return Some(String::from("global_asm!"));
        }
        if let Some((_, rest)) = trimmed.split_once("fn ")
            && let Some(name) = leading_ident(rest)
        {
            return Some(name);
        }
        if let Some((_, rest)) = trimmed.split_once("static ") {
            let rest = rest.strip_prefix("mut ").unwrap_or(rest);
            if let Some(name) = leading_ident(rest) {
                return Some(name);
            }
        }
        index += 1;
    }
    None
}

fn count_unsafe_tokens(text: &str) -> usize {
    strip_non_code(text, false)
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .filter(|token| *token == "unsafe")
        .count()
}

fn check_unsafe(root: &Path) -> GateResult<()> {
    let mut firmware_seen = BTreeSet::new();
    for relative in git_files(root)? {
        if Path::new(relative.as_str()).extension() != Some(OsStr::new("rs")) {
            continue;
        }
        let text = read_text(root, &relative)?;
        let suppressions = find_suppressions(&text);
        let tokens = count_unsafe_tokens(&text);
        if relative.starts_with("emulator/") {
            if tokens != 0 {
                return Err(
                    format!("{relative}: emulator contains {tokens} unsafe token(s)").into(),
                );
            }
            if let Some(suppression) = suppressions.first() {
                return Err(format!(
                    "{relative}:{}: emulator unsafe_code {} suppression",
                    suppression.line, suppression.kind
                )
                .into());
            }
            continue;
        }
        if !relative.starts_with("firmware/") {
            continue;
        }
        if tokens == 0 && suppressions.is_empty() {
            continue;
        }
        let _inserted = firmware_seen.insert(relative.clone());
        let allowed = ARM_UNSAFE
            .iter()
            .find(|entry| entry.path == relative.as_str())
            .ok_or_else(|| format!("{relative}: unlisted unsafe file (tokens={tokens})"))?;
        if tokens != allowed.tokens {
            return Err(format!(
                "{relative}: expected {} unsafe tokens, found {tokens}",
                allowed.tokens
            )
            .into());
        }
        if suppressions.len() != allowed.suppressions.len() {
            return Err(format!(
                "{relative}: expected {} unsafe_code suppressions, found {}",
                allowed.suppressions.len(),
                suppressions.len()
            )
            .into());
        }
        for suppression in &suppressions {
            if !allowed
                .suppressions
                .iter()
                .any(|expected| matches(suppression, expected))
            {
                return Err(format!(
                    "{relative}:{}: unexpected unsafe_code {} for {:?} with reason {:?}",
                    suppression.line, suppression.kind, suppression.symbol, suppression.reason
                )
                .into());
            }
        }
        for expected in allowed.suppressions {
            if !suppressions
                .iter()
                .any(|suppression| matches(suppression, expected))
            {
                return Err(format!(
                    "{relative}: missing unsafe_code {} for {} with reason {:?}",
                    expected.kind, expected.symbol, expected.reason
                )
                .into());
            }
        }
    }
    for allowed in ARM_UNSAFE {
        if !firmware_seen.contains(allowed.path) {
            return Err(format!(
                "{}: allowlisted unsafe file has no unsafe tokens or suppressions",
                allowed.path
            )
            .into());
        }
    }
    println!("unsafe: OK");
    Ok(())
}

fn matches(suppression: &Suppression, expected: &SuppressionAllow) -> bool {
    suppression.symbol.as_deref() == Some(expected.symbol)
        && suppression.kind.as_str() == expected.kind
        && suppression.reason.as_deref() == Some(expected.reason)
}

fn check_locks(root: &Path) -> GateResult<()> {
    let files = git_files(root)?;
    let temp = TempDir::new("thd75-fresh")?;
    let mut errors = Vec::new();
    if let Err(error) = copy_root_file(root, "deny.toml", temp.path()) {
        errors.push(error.to_string());
    }
    for workspace in ["emulator", "firmware"] {
        if let Err(error) = check_workspace_lock(root, &files, workspace, temp.path()) {
            errors.push(error.to_string());
        }
    }
    if let Err(error) = run_check_licenses(root, temp.path()) {
        errors.push(error.to_string());
    }
    if errors.is_empty() {
        println!("locks: OK");
        Ok(())
    } else {
        for error in &errors {
            println!("{error}");
        }
        Err(format!("locks: {} finding(s)", errors.len()).into())
    }
}

fn check_workspace_lock(
    root: &Path,
    files: &[String],
    workspace: &str,
    temp_root: &Path,
) -> GateResult<()> {
    let workspace_root = root.join(workspace);
    let lock = workspace_root.join("Cargo.lock");
    if !lock.is_file() {
        return Err(format!("locks: missing {}", lock.display()).into());
    }
    let lock_relative = format!("{workspace}/Cargo.lock");
    if !is_tracked(root, &lock_relative)? {
        return Err(format!("locks: {lock_relative} is not tracked").into());
    }
    let channel = config_value(root, &format!("{workspace}/rust-toolchain.toml"), "channel")?;
    run_cargo_metadata_locked(&workspace_root, &channel, workspace)?;
    copy_workspace_metadata(root, files, workspace, temp_root)?;
    let temp_workspace = temp_root.join(workspace);
    let mut generate = cargo_for(&channel);
    let _ = generate
        .arg("generate-lockfile")
        .current_dir(&temp_workspace)
        .env_remove("CARGO_TARGET_DIR");
    run_command(
        generate,
        &format!("locks: {workspace} fresh generate-lockfile"),
    )?;
    run_cargo_metadata_locked(&temp_workspace, &channel, &format!("{workspace} fresh"))?;
    run_audit(&temp_workspace.join("Cargo.lock"), &channel, workspace)?;
    run_deny(
        &temp_root.join("deny.toml"),
        &temp_workspace,
        &channel,
        workspace,
    )?;
    Ok(())
}

fn copy_root_file(root: &Path, relative: &str, temp_root: &Path) -> GateResult<()> {
    let source = repo_path(root, relative)?;
    let destination = temp_root.join(relative);
    let _bytes = fs::copy(source, destination)?;
    Ok(())
}

fn run_check_licenses(root: &Path, temp_root: &Path) -> GateResult<()> {
    let binary = env::var_os("CHECK_LICENSES_BIN")
        .map_or_else(|| root.join("target/check-licenses"), PathBuf::from);
    let status = Command::new(binary).arg("source").arg(temp_root).status()?;
    if !status.success() {
        return Err(format!("locks: fresh check-licenses failed with {status}").into());
    }
    Ok(())
}

fn cargo_for(channel: &str) -> Command {
    let mut command = Command::new("rustup");
    let _ = command.args(["run", channel, "cargo"]);
    command
}

fn copy_workspace_metadata(
    root: &Path,
    files: &[String],
    workspace: &str,
    temp_root: &Path,
) -> GateResult<()> {
    let prefix = format!("{workspace}/");
    for relative in files {
        if !relative.starts_with(&prefix) {
            continue;
        }
        let name = Path::new(relative)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("");
        let keep = name == "Cargo.toml"
            || name == "rust-toolchain.toml"
            || relative.ends_with("/.cargo/config.toml")
            || relative.ends_with("/src/lib.rs")
            || relative.ends_with("/src/main.rs");
        if !keep {
            continue;
        }
        let source = repo_path(root, relative)?;
        let destination = temp_root.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let _bytes = fs::copy(source, destination)?;
    }
    Ok(())
}

fn run_cargo_metadata_locked(dir: &Path, channel: &str, label: &str) -> GateResult<()> {
    let mut command = cargo_for(channel);
    let _ = command
        .args(["metadata", "--locked", "--format-version", "1"])
        .current_dir(dir)
        .env_remove("CARGO_TARGET_DIR")
        .stdout(Stdio::null());
    run_command(command, &format!("locks: {label} cargo metadata --locked"))
}

fn run_audit(lock: &Path, channel: &str, label: &str) -> GateResult<()> {
    let mut command = cargo_for(channel);
    let _ = command.args(["audit", "--no-fetch", "--deny", "warnings"]);
    if let Some(db) = env::var_os("AUDIT_DB") {
        let _ = command.arg("--db").arg(db);
    }
    let _ = command.arg("--file").arg(lock);
    run_command(command, &format!("locks: {label} fresh cargo audit"))
}

fn run_deny(config: &Path, workspace: &Path, channel: &str, label: &str) -> GateResult<()> {
    let mut command = cargo_for(channel);
    let _ = command
        .args(["deny", "--locked", "--config"])
        .arg(config)
        .arg("--manifest-path")
        .arg(workspace.join("Cargo.toml"))
        .arg("check")
        .current_dir(workspace)
        .env_remove("CARGO_TARGET_DIR");
    run_command(command, &format!("locks: {label} fresh cargo deny"))
}

fn run_command(mut command: Command, label: &str) -> GateResult<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(format!("{label} failed with {status}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN_OK: &str = "#![deny(unsafe_code)]\n//! The application denies unsafe code.\n";
    const HEADER_OK: &str = "#[cfg(all(target_arch = \"arm\", target_os = \"none\"))]\n#[expect(\n    unsafe_code,\n    reason = \"linker.ld places this packed metadata block at 0x40..0x100 immediately after __vector_table.\"\n)]\n#[unsafe(link_section = \".firmware_header.metadata\")]\n#[used]\nstatic HEADER: u8 = 0;\n";
    const START_OK: &str = "#![cfg_attr(\n    all(target_arch = \"arm\", target_os = \"none\"),\n    expect(\n        unsafe_code,\n        reason = \"ARM startup assembly initializes banked stacks and clears the linker-defined BSS before entering Rust.\"\n    )\n)]\n#[cfg(all(target_arch = \"arm\", target_os = \"none\"))]\ncore::arch::global_asm!(\"nop\");\n";

    fn write_file(root: &Path, relative: &str, content: &str) -> GateResult<()> {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)?;
        Ok(())
    }

    fn init_repo(root: &Path) -> GateResult<()> {
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()?;
        if !status.success() {
            return Err(format!("git init failed with {status}").into());
        }
        Ok(())
    }

    fn assert_unsafe_fails(root: &Path, message: &str) {
        assert!(check_unsafe(root).is_err(), "{message}");
    }

    fn write_arm_fixture(root: &Path) -> GateResult<()> {
        write_file(root, "emulator/src/lib.rs", "pub fn safe() {}\n")?;
        write_file(
            root,
            "firmware/dumper-omap/src/registers.rs",
            "#[must_use]\n#[expect(unsafe_code, reason = \"MMIO loads require a volatile pointer read.\")]\nfn read() -> u32 { unsafe { 0 } }\n#[expect(unsafe_code, reason = \"MMIO stores require a volatile pointer write.\")]\nfn write() { unsafe { } }\n",
        )?;
        write_file(root, "firmware/dumper/src/header.rs", HEADER_OK)?;
        write_file(root, "firmware/dumper/src/start.rs", START_OK)?;
        write_file(root, "firmware/dumper/src/main.rs", MAIN_OK)?;
        Ok(())
    }

    #[test]
    fn git_files_and_punctuation_cover_untracked_and_skip_ignored()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new("thd75-gate-files")?;
        init_repo(temp.path())?;
        write_file(temp.path(), ".gitignore", "ignored.txt\nignored.md\n")?;
        write_file(temp.path(), "tracked.txt", "ok\n")?;
        write_file(temp.path(), ".hidden/file.txt", "dot\n")?;
        write_file(temp.path(), "ignored.txt", "ignored\n")?;
        let files = git_files(temp.path())?;
        assert!(
            files.iter().any(|file| file.as_str() == "tracked.txt"),
            "untracked file missing"
        );
        assert!(
            files.iter().any(|file| file.as_str() == ".hidden/file.txt"),
            "dot path missing"
        );
        assert!(
            !files.iter().any(|file| file.as_str() == "ignored.txt"),
            "ignored file included"
        );
        write_file(temp.path(), "plain.md", "plain\n")?;
        check_punctuation(temp.path())?;
        let dash = '\u{2014}';
        write_file(temp.path(), "ignored.md", &format!("ignored {dash}\n"))?;
        check_punctuation(temp.path())?;
        write_file(temp.path(), "dash.md", &format!("dash {dash}\n"))?;
        assert!(
            check_punctuation(temp.path()).is_err(),
            "em dash must fail punctuation check"
        );
        Ok(())
    }

    #[test]
    fn config_requires_pins_and_msrv() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new("thd75-gate-config")?;
        write_file(
            temp.path(),
            "emulator/rust-toolchain.toml",
            "channel = \"1.99.1\"\ncomponents = [\"clippy\", \"rustfmt\", \"llvm-tools-preview\"]\n",
        )?;
        write_file(
            temp.path(),
            "emulator/Cargo.toml",
            "rust-version = \"1.99\"\nunsafe_code = \"forbid\"\n",
        )?;
        write_file(
            temp.path(),
            "firmware/rust-toolchain.toml",
            "channel = \"nightly-2026-11-08\"\ncomponents = [\"rust-src\", \"llvm-tools-preview\", \"clippy\", \"rustfmt\"]\n",
        )?;
        write_file(
            temp.path(),
            "firmware/Cargo.toml",
            "rust-version = \"1.99\"\nunsafe_code = \"deny\"\n",
        )?;
        check_config(temp.path())?;
        write_file(
            temp.path(),
            "firmware/Cargo.toml",
            "rust-version = \"1.95\"\nunsafe_code = \"deny\"\n",
        )?;
        assert!(
            check_config(temp.path()).is_err(),
            "wrong MSRV must fail config check"
        );
        Ok(())
    }

    #[test]
    fn unsafe_audit_accepts_arm_fixture_and_rejects_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new("thd75-gate-unsafe")?;
        init_repo(temp.path())?;
        write_arm_fixture(temp.path())?;
        check_unsafe(temp.path())?;

        let commented = format!(
            "// unsafe\n/* unsafe #[expect(unsafe_code, reason = \"fake\")] */\n{START_OK}"
        );
        write_file(temp.path(), "firmware/dumper/src/start.rs", &commented)?;
        check_unsafe(temp.path())?;
        write_file(temp.path(), "firmware/dumper/src/start.rs", START_OK)?;

        let bad_reason = START_OK.replace(
            "ARM startup assembly initializes banked stacks and clears the linker-defined BSS before entering Rust.",
            "wrong",
        );
        write_file(temp.path(), "firmware/dumper/src/start.rs", &bad_reason)?;
        assert_unsafe_fails(temp.path(), "malformed nested cfg_attr reason must fail");
        let missing_reason = START_OK.replace(
            "reason = \"ARM startup assembly initializes banked stacks and clears the linker-defined BSS before entering Rust.\"",
            "",
        );
        write_file(temp.path(), "firmware/dumper/src/start.rs", &missing_reason)?;
        assert_unsafe_fails(temp.path(), "missing nested cfg_attr reason must fail");
        let extra_operation = format!("{START_OK}unsafe fn extra() {{}}\n");
        write_file(
            temp.path(),
            "firmware/dumper/src/start.rs",
            &extra_operation,
        )?;
        assert_unsafe_fails(temp.path(), "extra unsafe operation must fail");
        write_file(temp.path(), "firmware/dumper/src/start.rs", START_OK)?;

        let fake_comment = format!("/* #[expect(unsafe_code, reason = \"fake\")] */\n{HEADER_OK}");
        write_file(temp.path(), "firmware/dumper/src/header.rs", &fake_comment)?;
        check_unsafe(temp.path())?;
        let extra_suppression =
            format!("{HEADER_OK}#[expect(unsafe_code, reason = \"extra\")]\nfn extra() {{}}\n");
        write_file(
            temp.path(),
            "firmware/dumper/src/header.rs",
            &extra_suppression,
        )?;
        assert_unsafe_fails(temp.path(), "extra suppression must fail");
        write_file(temp.path(), "firmware/dumper/src/header.rs", HEADER_OK)?;

        write_file(
            temp.path(),
            "firmware/dumper/src/unused.rs",
            "#[expect(unsafe_code, reason = \"unused\")]\nfn unused() {}\n",
        )?;
        assert_unsafe_fails(temp.path(), "uncompiled module suppression must fail");
        write_file(temp.path(), "firmware/dumper/src/unused.rs", "")?;

        write_file(
            temp.path(),
            "firmware/dumper/src/main.rs",
            "#![deny(unsafe_code)]\nfn extra() { unsafe { } }\n",
        )?;
        assert_unsafe_fails(temp.path(), "new unsafe token must fail");
        write_file(temp.path(), "firmware/dumper/src/main.rs", MAIN_OK)?;

        write_file(
            temp.path(),
            "firmware/dumper/src/header.rs",
            "#[expect(unsafe_code, reason = \"changed reason\")]\n#[unsafe(link_section = \".firmware_header.metadata\")]\nstatic HEADER: u8 = 0;\n",
        )?;
        assert_unsafe_fails(temp.path(), "modified reason must fail");
        write_file(temp.path(), "firmware/dumper/src/header.rs", HEADER_OK)?;

        write_file(
            temp.path(),
            "firmware/dumper/src/main.rs",
            "#![deny(unsafe_code)]\n#[allow(unsafe_code)]\nfn extra() {}\n",
        )?;
        assert_unsafe_fails(temp.path(), "hidden allow must fail");
        write_file(
            temp.path(),
            "firmware/dumper/src/main.rs",
            "#![deny(unsafe_code)]\n#[cfg_attr(test, allow(unsafe_code))]\nfn extra() {}\n",
        )?;
        assert_unsafe_fails(temp.path(), "cfg_attr allow must fail");
        write_file(temp.path(), "firmware/dumper/src/main.rs", MAIN_OK)?;

        write_file(temp.path(), ".gitignore", "firmware/ignored.rs\n")?;
        write_file(
            temp.path(),
            "firmware/ignored.rs",
            "fn ignored() { unsafe { } }\n",
        )?;
        check_unsafe(temp.path())?;
        write_file(
            temp.path(),
            "firmware/extra.rs",
            "fn extra() { unsafe { } }\n",
        )?;
        assert_unsafe_fails(temp.path(), "untracked unsafe file must fail");
        Ok(())
    }

    #[test]
    fn unsafe_audit_rejects_emulator_tokens_and_suppressions()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new("thd75-gate-emulator")?;
        init_repo(temp.path())?;
        write_arm_fixture(temp.path())?;
        write_file(
            temp.path(),
            "emulator/src/lib.rs",
            "/* unsafe */\npub const HTML: &str = \"style-src 'unsafe-inline'\";\n",
        )?;
        check_unsafe(temp.path())?;
        write_file(
            temp.path(),
            "emulator/src/lib.rs",
            "#[cfg(test)]\nfn extra() { unsafe { } }\n",
        )?;
        assert_unsafe_fails(temp.path(), "emulator cfg(test) unsafe token must fail");
        write_file(
            temp.path(),
            "emulator/src/lib.rs",
            "#[allow(unsafe_code)]\npub fn safe() {}\n",
        )?;
        assert_unsafe_fails(temp.path(), "emulator suppression must fail");
        write_file(
            temp.path(),
            "emulator/src/lib.rs",
            "#[cfg_attr(test, allow(unsafe_code))]\npub fn safe() {}\n",
        )?;
        assert_unsafe_fails(temp.path(), "emulator cfg_attr suppression must fail");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn repo_path_rejects_symlink_escape() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new("thd75-gate-link")?;
        let outside = TempDir::new("thd75-gate-outside")?;
        write_file(outside.path(), "outside.txt", "outside\n")?;
        init_repo(temp.path())?;
        symlink(
            outside.path().join("outside.txt"),
            temp.path().join("link.txt"),
        )?;
        assert!(
            repo_path(temp.path(), "link.txt").is_err(),
            "symlink escape must fail"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn punctuation_skips_directory_symlink() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new("thd75-gate-dir-link")?;
        let outside = TempDir::new("thd75-gate-dir-outside")?;
        init_repo(temp.path())?;
        write_file(temp.path(), "plain.md", "plain\n")?;
        symlink(outside.path(), temp.path().join("recovery"))?;
        check_punctuation(temp.path())?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn temp_dir_skips_existing_dangling_symlink() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let prefix = format!("thd75-gate-dangling-{}", std::process::id());
        let base = env::temp_dir();
        let occupied = base.join(format!("{prefix}-{}-0", std::process::id()));
        let _removed = fs::remove_file(&occupied);
        let _removed = fs::remove_dir_all(&occupied);
        symlink(base.join("missing-target"), &occupied)?;
        let temp = TempDir::new(&prefix)?;
        assert_ne!(
            temp.path(),
            occupied.as_path(),
            "temp dir reused a dangling symlink path"
        );
        assert!(temp.path().is_dir(), "temp dir was not created");
        let _removed = fs::remove_file(&occupied);
        Ok(())
    }

    #[test]
    fn tracked_files_require_git_index() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new("thd75-gate-tracked")?;
        init_repo(temp.path())?;
        write_file(temp.path(), "tracked.txt", "ok\n")?;
        write_file(temp.path(), "untracked.txt", "no\n")?;
        let status = Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(temp.path())
            .status()?;
        assert!(status.success(), "git add failed");
        assert!(
            is_tracked(temp.path(), "tracked.txt")?,
            "tracked file was not recognized"
        );
        assert!(
            !is_tracked(temp.path(), "untracked.txt")?,
            "untracked file was accepted"
        );
        Ok(())
    }
}
