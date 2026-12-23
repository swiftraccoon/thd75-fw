// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Request and read frames one at a time through the actual CLI process.

use std::{
    env,
    io::{Read, Write},
    process::{ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use thd75_emu_cli as _;

use anyhow::{Context, Result, ensure};
// The CLI binary owns the PNG encoder. This client only reads RGB8 frames.
use png as _;
use thd75_emu::{HEIGHT, WIDTH};

fn exchange(mut input: ChildStdin, mut output: ChildStdout) -> Result<()> {
    // Withhold each command until its predecessor's complete RGB8 payload
    // arrives. Sending all commands up front would conceal a missing flush.
    let mut frame = |command: &str, expected: &str| -> Result<Vec<u8>> {
        if !command.is_empty() {
            writeln!(input, "{command}")?;
            input.flush()?;
        }
        let header = format!("LCD1 {expected} 129600\n");
        let mut bytes = vec![0; header.len()];
        output.read_exact(&mut bytes)?;
        ensure!(
            bytes == header.as_bytes(),
            "wrong header after {command:?}: {bytes:?}"
        );
        let mut rgb = vec![0; WIDTH * HEIGHT * 3];
        output.read_exact(&mut rgb)?;
        ensure!(
            rgb.array_windows::<2>().any(|[a, b]| a != b),
            "uniform frame after {command:?}"
        );
        Ok(rgb)
    };

    let home = frame("", "Home - 0")?;
    ensure!(frame("frame", "Home - 0")? == home, "frame changed Home");
    let grid = frame("menu", "Grid - 1")?;
    let group = frame("enter", "Group 10- 1")?;
    let item = frame("enter", "Item 100 1")?;
    ensure!(home != grid && grid != group && group != item, "stale LCD");
    ensure!(frame("down", "Item 101 1")? != item, "unchanged item");
    let edit = frame("enter", "Editor 101 1")?;
    ensure!(
        frame("down", "Editor 101 1")? != edit,
        "choice did not move"
    );
    drop(frame("cancel", "Item 101 1")?);
    ensure!(
        frame("enter", "Editor 101 1")? == edit,
        "cancel changed setting"
    );
    drop(frame("down", "Editor 101 1")?);
    drop(frame("save", "Item 101 1")?);
    drop(frame("up", "Item 100 1")?);
    ensure!(frame("back", "Group 10- 1")? == group, "group mismatch");
    ensure!(frame("back", "Grid - 1")? == grid, "grid mismatch");
    ensure!(frame("back", "Home - 0")? == home, "Home mismatch");

    // Keep stdin open. Only the quit command should end this conversation.
    writeln!(input, "quit")?;
    input.flush()?;
    ensure!(output.read(&mut [0])? == 0, "unexpected output after quit");
    Ok(())
}

/// Bound the wait for a hung child even when the client's read is blocked.
fn session(client: fn(ChildStdin, ChildStdout) -> Result<()>) -> Result<(ExitStatus, String)> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_thd75-emu-cli"));
    let _ = command
        .arg(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?)
        .arg("--pipe");
    if let Some(boot) = env::var_os("THD75_BOOT") {
        let _ = command.arg("--boot").arg(boot);
    }
    if env::var_os("THD75_REPLY").is_some() {
        let _ = command.arg("--reply");
    } else {
        let _ = command.arg("--timeout");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let input = child.stdin.take().context("missing CLI stdin")?;
    let output = child.stdout.take().context("missing CLI stdout")?;

    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let _reader = scope.spawn(move || {
            drop(tx.send(client(input, output)));
        });
        let result = rx.recv_timeout(Duration::from_secs(60));
        if !matches!(result, Ok(Ok(()))) {
            drop(child.kill());
        }
        let output = child.wait_with_output()?;
        let diagnostic = String::from_utf8(output.stderr)?;
        result
            .context("CLI failed to flush a complete frame or exit in time")?
            .with_context(|| format!("CLI exited with {}: {diagnostic}", output.status))?;
        Ok((output.status, diagnostic))
    })
}

fn check(condition: bool, message: impl Into<String>) -> Result<(), Box<dyn std::error::Error>> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

#[test]
#[ignore = "requires THD75_SECTIONS, optionally THD75_BOOT and THD75_REPLY"]
fn pipe_flushes_each_frame_and_quits() -> Result<(), Box<dyn std::error::Error>> {
    let (status, diagnostic) = session(exchange)?;
    check(
        status.success(),
        format!("CLI exited with {status}: {diagnostic}"),
    )?;
    Ok(())
}

#[test]
#[ignore = "requires THD75_SECTIONS, optionally THD75_BOOT and THD75_REPLY"]
fn pipe_rejects_back_at_home_without_another_frame() -> Result<(), Box<dyn std::error::Error>> {
    let (status, diagnostic) = session(|mut input, mut output| {
        let header = b"LCD1 Home - 0 129600\n";
        let mut first = vec![0; header.len() + WIDTH * HEIGHT * 3];
        output.read_exact(&mut first)?;
        ensure!(first.starts_with(header), "expected initial Home frame");
        writeln!(input, "back")?;
        input.flush()?;
        ensure!(output.read(&mut [0])? == 0, "unexpected frame after back");
        Ok(())
    })?;
    check(!status.success(), "back at Home should fail")?;
    check(
        diagnostic.contains("back is unavailable at Home"),
        format!("unexpected error: {diagnostic}"),
    )?;
    Ok(())
}
