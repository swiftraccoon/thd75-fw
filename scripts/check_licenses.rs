// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! License policy checks for the emulator and firmware workspaces.
//!
//! `source` verifies the pinned Unicorn packages, project licenses and
//! `publish = false`, and prints the linked-emulator distribution notice.
//! `distribution` runs the same checks and exits non-zero while the
//! distribution block is unresolved.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

type CheckResult<T> = Result<T, Box<dyn Error>>;

const UNICORN_VERSION: &str = "2.1.5";
const UNICORN_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";
const UNICORN_ENGINE: &str = "unicorn-engine";
const UNICORN_ENGINE_SYS: &str = "unicorn-engine-sys";
const UNICORN_ENGINE_CHECKSUM: &str =
    "c16b5d5186d9400cd3bf9f892ed826cb724f69b906bbe66811527df73eaf7a33";
const UNICORN_ENGINE_SYS_CHECKSUM: &str =
    "685282714d35a6fbfed0ae14d81bb11c91838bc7a165cac778321679a7bb91d8";

const EMULATOR_LICENSE: &str = "GPL-3.0-only";
const FIRMWARE_LICENSE: &str = "GPL-2.0-or-later";
const EMULATOR_PACKAGES: [&str; 3] = ["thd75-emu", "thd75-emu-cli", "thd75-emu-gui"];
const FIRMWARE_PACKAGES: [&str; 2] = ["dumper", "dumper-omap"];

const DISTRIBUTION_BLOCK: &str = "emulator distribution is blocked because thd75-emu is GPL-3.0-only \
    and links unicorn-engine 2.1.5 (GPL-2.0-only). Source checks verify the pinned packages only";

#[derive(Debug, Clone, Copy)]
struct PinnedPackage {
    name: &'static str,
    version: &'static str,
    checksum: &'static str,
}

const PINNED_PACKAGES: [PinnedPackage; 2] = [
    PinnedPackage {
        name: UNICORN_ENGINE,
        version: UNICORN_VERSION,
        checksum: UNICORN_ENGINE_CHECKSUM,
    },
    PinnedPackage {
        name: UNICORN_ENGINE_SYS,
        version: UNICORN_VERSION,
        checksum: UNICORN_ENGINE_SYS_CHECKSUM,
    },
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> CheckResult<()> {
    let mut args = std::env::args().skip(1);
    let command = args
        .next()
        .ok_or("usage: check_licenses <source|distribution> [root]")?;
    let root = args
        .next()
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    if args.next().is_some() {
        return Err("usage: check_licenses <source|distribution> [root]".into());
    }
    match command.as_str() {
        "source" => {
            check_source(&root)?;
            println!("notice: {DISTRIBUTION_BLOCK}");
            Ok(())
        }
        "distribution" => {
            check_source(&root)?;
            Err(DISTRIBUTION_BLOCK.to_owned().into())
        }
        other => Err(format!("unknown command: {other}").into()),
    }
}

fn check_source(root: &Path) -> CheckResult<()> {
    let root = root.canonicalize()?;
    let root = root.as_path();
    let config = root.join("deny.toml");
    let allow = taplo_get_lines(root, "deny.toml", "licenses.allow")?;
    check_no_global_gpl(&allow)?;

    let pin = taplo_get(
        root,
        "emulator/Cargo.toml",
        "workspace.dependencies.unicorn-engine.version",
    )?;
    check_pin(&pin)?;

    let emulator_license = taplo_get(root, "emulator/Cargo.toml", "workspace.package.license")?;
    let emulator_publish = taplo_get(root, "emulator/Cargo.toml", "workspace.package.publish")?;
    check_workspace_manifest(&emulator_license, &emulator_publish, EMULATOR_LICENSE)?;
    check_members(root, "emulator", &EMULATOR_PACKAGES)?;

    let firmware_license = taplo_get(root, "firmware/Cargo.toml", "workspace.package.license")?;
    let firmware_publish = taplo_get(root, "firmware/Cargo.toml", "workspace.package.publish")?;
    check_workspace_manifest(&firmware_license, &firmware_publish, FIRMWARE_LICENSE)?;
    check_members(root, "firmware", &FIRMWARE_PACKAGES)?;

    cargo_metadata_locked(root, "emulator")?;
    cargo_metadata_locked(root, "firmware")?;

    let emulator_tsv = cargo_deny_list(root, "emulator", &config)?;
    check_emulator_licenses(&emulator_tsv)?;
    let firmware_tsv = cargo_deny_list(root, "firmware", &config)?;
    check_firmware_licenses(&firmware_tsv)?;

    let names = taplo_get_lines(root, "emulator/Cargo.lock", "package[*].name")?;
    let indices = find_pinned_indices(&names)?;
    for (slot, package) in PINNED_PACKAGES.iter().enumerate() {
        let index = *indices
            .get(slot)
            .ok_or("pinned package index out of range")?;
        let version = taplo_get(
            root,
            "emulator/Cargo.lock",
            &format!("package[{index}].version"),
        )?;
        let source = taplo_get(
            root,
            "emulator/Cargo.lock",
            &format!("package[{index}].source"),
        )?;
        let checksum = taplo_get(
            root,
            "emulator/Cargo.lock",
            &format!("package[{index}].checksum"),
        )?;
        check_pinned_details(package, &version, &source, &checksum)?;
    }
    Ok(())
}

fn check_members(root: &Path, workspace: &str, expected: &[&str]) -> CheckResult<()> {
    for name in expected {
        let manifest = format!("{workspace}/{name}/Cargo.toml");
        let member_name = taplo_get(root, &manifest, "package.name")?;
        let license_workspace = taplo_get(root, &manifest, "package.license.workspace")?;
        let publish_workspace = taplo_get(root, &manifest, "package.publish.workspace")?;
        check_member_manifest(&member_name, &license_workspace, &publish_workspace, name)?;
    }
    Ok(())
}

fn parse_license_tsv(tsv: &str) -> CheckResult<BTreeMap<String, Vec<String>>> {
    let mut lines = tsv.lines();
    let header = lines.next().ok_or("empty license listing")?;
    let columns: Vec<&str> = header.split('\t').collect();
    if columns.first().copied() != Some("crate") {
        return Err(format!("unexpected license listing header: {header:?}").into());
    }
    let mut by_license: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let row: Vec<&str> = line.split('\t').collect();
        if row.len() != columns.len() {
            return Err(format!(
                "license listing row has {} columns, expected {}: {line:?}",
                row.len(),
                columns.len()
            )
            .into());
        }
        let crate_id = *row.first().ok_or("license listing row is empty")?;
        if crate_id.is_empty() {
            return Err("license listing row has an empty crate name".into());
        }
        for (index, value) in row.iter().enumerate().skip(1) {
            if *value == "X" {
                let license = columns.get(index).ok_or("license listing column missing")?;
                by_license
                    .entry(license.to_string())
                    .or_default()
                    .push(crate_id.to_owned());
            } else if !value.is_empty() {
                return Err(
                    format!("unexpected license listing marker {value:?} for {crate_id}").into(),
                );
            }
        }
    }
    for crates in by_license.values_mut() {
        crates.sort();
    }
    Ok(by_license)
}

fn crate_name(crate_id: &str) -> &str {
    crate_id.split_once('@').map_or(crate_id, |(name, _)| name)
}

fn check_license_exact(
    by_license: &BTreeMap<String, Vec<String>>,
    license: &str,
    expected: &[&str],
) -> CheckResult<()> {
    let actual: &[String] = by_license.get(license).map_or(&[], Vec::as_slice);
    let mut expected_sorted = expected.to_vec();
    expected_sorted.sort_unstable();
    if !actual
        .iter()
        .map(String::as_str)
        .eq(expected_sorted.iter().copied())
    {
        let actual_display: Vec<&str> = actual.iter().map(String::as_str).collect();
        return Err(format!(
            "license {license}: expected {expected_sorted:?}, found {actual_display:?}"
        )
        .into());
    }
    Ok(())
}

fn check_license_names(
    by_license: &BTreeMap<String, Vec<String>>,
    license: &str,
    expected: &[&str],
) -> CheckResult<()> {
    let actual: &[String] = by_license.get(license).map_or(&[], Vec::as_slice);
    let mut actual_names: Vec<&str> = actual.iter().map(|id| crate_name(id)).collect();
    actual_names.sort_unstable();
    let mut expected_sorted = expected.to_vec();
    expected_sorted.sort_unstable();
    if actual_names != expected_sorted {
        return Err(format!(
            "license {license}: expected crates {expected_sorted:?}, found {actual_names:?}"
        )
        .into());
    }
    Ok(())
}

fn check_emulator_licenses(tsv: &str) -> CheckResult<()> {
    let by_license = parse_license_tsv(tsv)?;
    check_license_exact(
        &by_license,
        "GPL-2.0",
        &["unicorn-engine@2.1.5", "unicorn-engine-sys@2.1.5"],
    )?;
    check_license_names(&by_license, EMULATOR_LICENSE, &EMULATOR_PACKAGES)?;
    check_license_exact(&by_license, FIRMWARE_LICENSE, &[])?;
    Ok(())
}

fn check_firmware_licenses(tsv: &str) -> CheckResult<()> {
    let by_license = parse_license_tsv(tsv)?;
    check_license_names(&by_license, FIRMWARE_LICENSE, &FIRMWARE_PACKAGES)?;
    check_license_exact(&by_license, "GPL-2.0", &[])?;
    check_license_exact(&by_license, EMULATOR_LICENSE, &[])?;
    Ok(())
}

fn find_pinned_indices(names: &[String]) -> CheckResult<[usize; 2]> {
    let mut indices = [0_usize; 2];
    for (slot, package) in PINNED_PACKAGES.iter().enumerate() {
        let mut matches = names
            .iter()
            .enumerate()
            .filter(|(_, name)| name.as_str() == package.name);
        let (index, _) = matches
            .next()
            .ok_or_else(|| format!("missing {} in Cargo.lock", package.name))?;
        if matches.next().is_some() {
            return Err(format!("duplicate {} in Cargo.lock", package.name).into());
        }
        *indices
            .get_mut(slot)
            .ok_or("pinned package index out of range")? = index;
    }
    let unicorn_count = names.iter().filter(|name| name.contains("unicorn")).count();
    if unicorn_count != PINNED_PACKAGES.len() {
        return Err(format!(
            "expected {} unicorn packages in Cargo.lock, found {unicorn_count}",
            PINNED_PACKAGES.len()
        )
        .into());
    }
    Ok(indices)
}

fn check_pinned_details(
    package: &PinnedPackage,
    version: &str,
    source: &str,
    checksum: &str,
) -> CheckResult<()> {
    if version != package.version {
        return Err(format!(
            "{}: expected version {}, found {version}",
            package.name, package.version
        )
        .into());
    }
    if source != UNICORN_SOURCE {
        return Err(format!(
            "{}: expected source {UNICORN_SOURCE}, found {source}",
            package.name
        )
        .into());
    }
    if checksum != package.checksum {
        return Err(format!(
            "{}: expected checksum {}, found {checksum}",
            package.name, package.checksum
        )
        .into());
    }
    Ok(())
}

fn check_workspace_manifest(license: &str, publish: &str, expected: &str) -> CheckResult<()> {
    if license != expected {
        return Err(format!("workspace license: expected {expected}, found {license}").into());
    }
    if publish != "false" {
        return Err(format!("workspace publish: expected false, found {publish}").into());
    }
    Ok(())
}

fn check_member_manifest(
    name: &str,
    license_workspace: &str,
    publish_workspace: &str,
    expected: &str,
) -> CheckResult<()> {
    if name != expected {
        return Err(format!("member name: expected {expected}, found {name}").into());
    }
    if license_workspace != "true" {
        return Err(format!("{name}: expected license.workspace = true").into());
    }
    if publish_workspace != "true" {
        return Err(format!("{name}: expected publish.workspace = true").into());
    }
    Ok(())
}

fn check_pin(version: &str) -> CheckResult<()> {
    let expected = format!("={UNICORN_VERSION}");
    if version != expected {
        return Err(format!("unicorn-engine pin: expected {expected}, found {version}").into());
    }
    Ok(())
}

fn check_no_global_gpl(allow: &[String]) -> CheckResult<()> {
    for license in allow {
        if license.starts_with("GPL") {
            return Err(format!("global GPL allowance found: {license}").into());
        }
    }
    Ok(())
}

fn taplo_get(root: &Path, file: &str, pattern: &str) -> CheckResult<String> {
    let path = root.join(file);
    let output = Command::new("taplo")
        .arg("get")
        .arg("-f")
        .arg(&path)
        .arg("-s")
        .arg(pattern)
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("taplo get {} {pattern} failed: {stderr}", path.display()).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn taplo_get_lines(root: &Path, file: &str, pattern: &str) -> CheckResult<Vec<String>> {
    let value = taplo_get(root, file, pattern)?;
    if value.is_empty() {
        return Ok(Vec::new());
    }
    Ok(value.lines().map(str::to_owned).collect())
}

fn cargo_metadata_locked(root: &Path, workspace: &str) -> CheckResult<()> {
    let dir = root.join(workspace);
    let manifest = dir.join("Cargo.toml");
    let status = Command::new("cargo")
        .args(["metadata", "--locked", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(&manifest)
        .current_dir(&dir)
        .env_remove("CARGO_TARGET_DIR")
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("cargo metadata --locked for {workspace} failed with {status}").into());
    }
    Ok(())
}

fn cargo_deny_list(root: &Path, workspace: &str, config: &Path) -> CheckResult<String> {
    let dir = root.join(workspace);
    let manifest = dir.join("Cargo.toml");
    let output = Command::new("cargo")
        .args(["deny", "--locked", "--config"])
        .arg(config)
        .arg("--manifest-path")
        .arg(&manifest)
        .args(["list", "-f", "tsv"])
        .current_dir(&dir)
        .env_remove("CARGO_TARGET_DIR")
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
    if !output.status.success() {
        return Err(format!("cargo deny list for {workspace} failed: {stderr}").into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMULATOR_TSV: &str = "crate\tGPL-2.0\tGPL-2.0-or-later\tGPL-3.0-only\tMIT\n\
        unicorn-engine@2.1.5\tX\t\t\t\n\
        unicorn-engine-sys@2.1.5\tX\t\t\t\n\
        thd75-emu@0.1.0\t\t\tX\t\n\
        thd75-emu-cli@0.1.0\t\t\tX\t\n\
        thd75-emu-gui@0.1.0\t\t\tX\t\n\
        anyhow@1.0.105\t\t\t\tX\n";

    const FIRMWARE_TSV: &str = "crate\tGPL-2.0-or-later\n\
        dumper@0.1.0\tX\n\
        dumper-omap@0.1.0\tX\n";

    #[test]
    fn valid_license_tables_pass() -> CheckResult<()> {
        check_emulator_licenses(EMULATOR_TSV)?;
        check_firmware_licenses(FIRMWARE_TSV)?;
        Ok(())
    }

    #[test]
    fn wrong_unicorn_version_is_rejected() -> CheckResult<()> {
        check_emulator_licenses(EMULATOR_TSV)?;
        let mutated = EMULATOR_TSV.replace("unicorn-engine@2.1.5", "unicorn-engine@2.1.6");
        assert!(
            check_emulator_licenses(&mutated).is_err(),
            "accepted unicorn-engine 2.1.6"
        );
        Ok(())
    }

    #[test]
    fn extra_gpl_package_is_rejected() -> CheckResult<()> {
        check_emulator_licenses(EMULATOR_TSV)?;
        check_firmware_licenses(FIRMWARE_TSV)?;
        let mut mutated = EMULATOR_TSV.to_owned();
        mutated.push_str("extra@1.0.0\tX\t\t\t\n");
        assert!(
            check_emulator_licenses(&mutated).is_err(),
            "accepted an extra GPL-2.0 package"
        );
        let mut firmware = FIRMWARE_TSV.to_owned();
        firmware.push_str("extra@1.0.0\tX\n");
        assert!(
            check_firmware_licenses(&firmware).is_err(),
            "accepted an extra firmware GPL-2.0-or-later package"
        );
        Ok(())
    }

    #[test]
    fn emulator_rejects_gpl_or_later_package() -> CheckResult<()> {
        check_emulator_licenses(EMULATOR_TSV)?;
        let mut mutated = EMULATOR_TSV.to_owned();
        mutated.push_str("extra@1.0.0\t\tX\t\t\n");
        assert!(
            check_emulator_licenses(&mutated).is_err(),
            "accepted a GPL-2.0-or-later package in the emulator"
        );
        Ok(())
    }

    #[test]
    fn missing_project_license_is_rejected() -> CheckResult<()> {
        check_emulator_licenses(EMULATOR_TSV)?;
        let mutated = EMULATOR_TSV.replace("thd75-emu-gui@0.1.0\t\t\tX\t\n", "");
        assert!(
            check_emulator_licenses(&mutated).is_err(),
            "accepted a missing emulator package"
        );
        Ok(())
    }

    #[test]
    fn global_gpl_allowance_is_rejected() -> CheckResult<()> {
        check_no_global_gpl(&[String::from("MIT")])?;
        let allow = vec![String::from("MIT"), String::from("GPL-2.0-or-later")];
        assert!(
            check_no_global_gpl(&allow).is_err(),
            "accepted a global GPL allowance"
        );
        Ok(())
    }

    #[test]
    fn pinned_lockfile_indices_are_checked() -> CheckResult<()> {
        let names = vec![
            String::from("anyhow"),
            String::from("unicorn-engine"),
            String::from("unicorn-engine-sys"),
        ];
        let indices = find_pinned_indices(&names)?;
        assert_eq!(indices, [1, 2], "wrong pinned indices");
        let missing = vec![String::from("unicorn-engine")];
        assert!(
            find_pinned_indices(&missing).is_err(),
            "accepted a missing unicorn-engine-sys"
        );
        let duplicate = vec![
            String::from("unicorn-engine"),
            String::from("unicorn-engine"),
            String::from("unicorn-engine-sys"),
        ];
        assert!(
            find_pinned_indices(&duplicate).is_err(),
            "accepted a duplicate unicorn-engine"
        );
        Ok(())
    }

    #[test]
    fn pinned_details_reject_mutations() -> CheckResult<()> {
        for package in PINNED_PACKAGES {
            check_pinned_details(&package, package.version, UNICORN_SOURCE, package.checksum)?;
            assert!(
                check_pinned_details(&package, "2.1.6", UNICORN_SOURCE, package.checksum).is_err(),
                "{}: accepted a wrong version",
                package.name
            );
            assert!(
                check_pinned_details(
                    &package,
                    package.version,
                    "git+https://example.invalid",
                    package.checksum
                )
                .is_err(),
                "{}: accepted a wrong source",
                package.name
            );
            assert!(
                check_pinned_details(&package, package.version, UNICORN_SOURCE, "00").is_err(),
                "{}: accepted a wrong checksum",
                package.name
            );
        }
        Ok(())
    }

    #[test]
    fn manifest_checks_reject_mutations() -> CheckResult<()> {
        check_workspace_manifest("GPL-3.0-only", "false", EMULATOR_LICENSE)?;
        assert!(
            check_workspace_manifest("GPL-2.0-or-later", "false", EMULATOR_LICENSE).is_err(),
            "accepted the wrong emulator license"
        );
        assert!(
            check_workspace_manifest("GPL-3.0-only", "true", EMULATOR_LICENSE).is_err(),
            "accepted publish = true"
        );
        check_member_manifest("thd75-emu", "true", "true", "thd75-emu")?;
        assert!(
            check_member_manifest("thd75-emu-cli", "true", "true", "thd75-emu").is_err(),
            "accepted the wrong member name"
        );
        assert!(
            check_member_manifest("thd75-emu", "false", "true", "thd75-emu").is_err(),
            "accepted a member license override"
        );
        assert!(
            check_member_manifest("thd75-emu", "true", "false", "thd75-emu").is_err(),
            "accepted a member publish override"
        );
        check_pin("=2.1.5")?;
        assert!(check_pin("2.1.5").is_err(), "accepted a caret pin");
        Ok(())
    }
}
