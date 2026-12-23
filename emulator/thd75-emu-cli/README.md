# thd75-emu-cli

Headless command-line front end for `thd75-emu`. Scripted runs print one
display digest per action. `--pipe` serves framed RGB8 pixels over standard
input and output. Both modes stop on the first rejected action.

## Run

[`run`] parses the process arguments, opens the requested radio and runs the
scripted actions. It returns the process exit status.

```no_run
fn main() -> anyhow::Result<()> {
    let _status = thd75_emu_cli::run()?;
    Ok(())
}
```

The command line accepts a sections directory or updater, DSP mode flags,
output paths and actions such as `select:101`, `tune:145500`, `wait:4`,
`ptt:down` and `ptt:up`. Output files are created exclusively and never
overwrite existing paths. WAV exports are written when their action runs,
so earlier WAV files remain if a later action fails. Other outputs are
written after the actions.

## Documentation

Run `thd75-emu-cli --help` for the action and option summary. The
`thd75-emu` crate documents the underlying `Radio` API.

[`run`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu-cli/src/lib.rs
