// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! V1.03 memory map and reset checks, shared by the two entry paths.
use crate::machine::{self, Cpu, KERNEL, cp15, current, hook, num, run, watch, word};
use crate::{DspMode, Images, boot, devices, images::digest, nor};
use anyhow::{Context, Result, ensure};
use unicorn_engine::{HookType, Prot, RegisterARM as Reg};

const DDR: u64 = 0xc000_0000;
const MAIN: u64 = 0xc017_0224;
const TASKS: u64 = 0xc017_e670;
const TABLE: u32 = 0xc3e0_0000;

pub(crate) fn map(cpu: &mut Cpu<'_>, images: &Images) -> Result<()> {
    for (address, length) in [
        (DDR, 0x400_0000),
        (0x01c0_0000, 0x40_0000),
        (0xfffe_0000, 0x2_0000),
        (0x6400_0000, 4096),
        (0x6500_0000, 4096),
        (0x1180_0000, 0x4_0000),
        (0x8000_0000, 0x2_0000),
    ] {
        cpu.mem_map(address, length, Prot::READ | Prot::WRITE)?;
    }
    cpu.mem_write(DDR, &images.firmware)?;
    cpu.mem_protect(DDR, images.firmware.len() as u64, Prot::READ | Prot::EXEC)?;
    for (source, bytes) in [
        (0x6060_0000, &images.art),
        (0x6150_0000, &images.font),
        (0x6160_0000, &images.data),
    ] {
        cpu.mem_map(source, bytes.len() as u64, Prot::READ)?;
        cpu.mem_write(source, bytes)?;
    }
    // The updater doesn't supply these three windows. Model erased flash.
    for (source, size) in [
        (0x6070_0000, 0x30000),
        (0x6100_0000, 0x30_0000),
        (0x6140_0000, 0x10_0000),
    ] {
        cpu.mem_map(source, size, Prot::READ)?;
        cpu.mem_write(source, &vec![0xff; usize::try_from(size)?])?;
    }
    // Both entry paths use the same modeled GPIO inputs. The first two
    // values agree with the bytes sampled after boot in programming mode.
    // Their levels at the boot decision remain unknown. In the timeout
    // model, clearing bit 7 at 0x01E26020 can return the first SD Card
    // capture to Home. The recorded_menu_bmps test checks that distinction.
    for (address, value) in [
        (0x01e2_6020, 0x0900_00c1),
        // The Boot Program samples bits 5 through 8 into 0xFFFF1FFE.
        (0x01e2_6048, 0x1d | (u32::from(images.boot_input()) << 5)),
        (0x01c2_2008, 24),
        (0x01e2_6098, 128),
        (0x01e2_60c0, 0x400),
        (0x01f0_e010, 0x300),
    ] {
        word(cpu, address, value)?;
    }
    let _ = hook(
        cpu,
        HookType::MEM_READ,
        0x01f0_d010,
        0x01f0_d013,
        |cpu, _, address, width, _| {
            ensure!(width == 4, "unexpected timer width");
            // The V1.03 clock reader at 0xC004740A reads low and then
            // high. Latch both words together, allowing busy waits to
            // make progress between 10 ms ticks. Controller deadlines
            // use the 0x16A80 counts/ms divisor at 0xC001ECC4.
            let ticks = u64::from(cpu.get_data().devices.ticks);
            let elapsed = cpu
                .get_data()
                .delays
                .wrapping_add(1000)
                .max(ticks * 10 * 0x1_6a80);
            cpu.get_data_mut().delays = elapsed;
            cpu.mem_write(address, &elapsed.to_le_bytes())?;
            Ok(())
        },
    )?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Factory,
    Cold,
    PowerButton,
}

fn reset(cpu: &mut Cpu<'_>, images: &Images, start: Start) -> Result<()> {
    let before = cpu.get_data().nor.activity();
    if start == Start::PowerButton {
        crate::power::set_button(cpu, true)?;
    }
    let _ = watch(cpu, 0xc018_0cac, |cpu| {
        let target = u32::try_from(cpu.reg_read(Reg::R12)?)?;
        let index = cpu.get_data().resets.len();
        ensure!(
            index < 18 && num(cpu, 0xc018_0cc0 + index as u64 * 4, 4)? == target,
            "unexpected initializer {index} at {target:#x}"
        );
        cpu.get_data_mut().resets.push(target);
        Ok(())
    })?;
    if let Some(rom) = &images.boot {
        boot::handoff(cpu, &rom.program, &rom.installed, images.boot_input())
            .context("stage 0 handoff")?;
        run(cpu, 0xc018_0c28, MAIN)?;
    } else {
        nor::attach(cpu)?;
        // Match the five status bytes observed at handoff and the modeled copy tail.
        cpu.mem_write(0xffff_1ffb, &[0, 0, 255, images.boot_input(), 0])?;
        cpu.mem_write(DDR + 0x28_0000, &vec![0xff; 0x8_0000])?;
        run(cpu, DDR, MAIN)?;
    }
    ensure!(
        cpu.get_data().resets.len() == 18,
        "incomplete application reset"
    );
    ensure!(
        cpu.reg_read(Reg::SP)? == 0xc24a_1da0 && cpu.reg_read(Reg::CPSR)? & 63 == 63,
        "unexpected application stack or mode"
    );
    ensure!(
        cp15(cpu)? == [0x5307d, TABLE, 0x5555_5555],
        "application CP15 mismatch"
    );
    ensure!(
        digest(&cpu.mem_read_as_vec(u64::from(TABLE), 0x4000)?)
            == "7554e61ddd054a804e151a7ef5cc4d4224fe65ff1ffc4f17d5421c9729716801",
        "application translation table mismatch"
    );
    ensure!(
        cpu.mem_read_as_vec(0xffff_0000, 64)? == images.vectors()?,
        "vector copy differs"
    );
    ensure!(
        cpu.mem_read_as_vec(0xc24a_0e8c, 8)? == b"V1.01.00",
        "boot version mismatch"
    );
    for (destination, expected) in [
        (
            0xc040_0000,
            images.art.get(..0x57400).context("short artwork")?,
        ),
        (
            0xc280_0000,
            images.font.get(..0xb7968).context("short font")?,
        ),
        (0xc2a0_0000, images.data.as_slice()),
    ] {
        ensure!(
            cpu.mem_read_as_vec(destination, expected.len())? == expected,
            "resource copy mismatch at {destination:#x}"
        );
    }
    let nor = &cpu.get_data().nor;
    let expected = match start {
        Start::Factory => (nor.bus_writes, nor.transactions) == (145, 4),
        Start::Cold => nor.activity() == before,
        // The tenth initializer samples GP0[1] and replaces the power
        // flag's page, possibly rotating a nearly full settings sector.
        Start::PowerButton => nor.replaced_page(before),
    };
    ensure!(
        !nor.is_pending() && expected,
        "unexpected reset settings traffic"
    );
    if start == Start::PowerButton {
        crate::power::set_button(cpu, false)?;
    }
    Ok(())
}

fn task(cpu: &Cpu<'_>, id: u64) -> Result<u64> {
    // The descriptor array is zero-based. Registry slot zero holds the
    // counts, so firmware task 25 occupies the final row (index 24).
    ensure!((1..=25).contains(&id), "invalid V1.03 task ID {id}");
    Ok(u64::from(num(cpu, TASKS + 28 * (id - 1) + 8, 4)? & !1))
}

fn scheduler(cpu: &mut Cpu<'_>) -> Result<()> {
    let app = task(cpu, 16)?;
    run(cpu, MAIN | 1, app)?;
    ensure!(
        current(cpu)? == 16 && cpu.reg_read(Reg::SP)? == 0xc23c_2960,
        "scheduler did not reach App"
    );
    // Counts change as the earlier Sys task registers objects. Compare
    // only at the first App instruction, before it starts peripherals.
    for (table, capacity, used) in [
        (0, 28, 25),
        (1, 29, 9),
        (2, 8, 4),
        (3, 26, 26),
        (5, 14, 8),
        (9, 30, 30),
        (12, 91, 90),
    ] {
        let root = u64::from(num(cpu, KERNEL + 0x50 + 4 * table, 4)?);
        ensure!(
            num(cpu, root, 2)? == capacity && num(cpu, root + 2, 2)? == used,
            "RTOS table {table} mismatch"
        );
        if table == 0 {
            for id in 1..=25 {
                let tcb = u64::from(num(cpu, root + 4 * id, 4)?);
                ensure!(
                    u64::from(num(cpu, tcb + 34, 2)?) == id
                        && u64::from(num(cpu, tcb + 56, 4)?) == task(cpu, id)? | 1,
                    "task {id} has unexpected descriptor"
                );
            }
        }
    }
    for table in [4, 6, 7, 8, 10, 11, 13] {
        ensure!(
            num(cpu, KERNEL + 0x50 + 4 * table, 4)? == 0,
            "unexpected RTOS table {table}"
        );
    }
    Ok(())
}

// The boot nibble selects defaults before the first settings write.
// Values in input order were observed at 0xC23E5765 on V1.03. Keep
// the expected selector independent of the firmware's own lookup.
pub(crate) const SELECTORS: [u8; 16] = [9, 5, 10, 9, 9, 6, 9, 7, 2, 0, 4, 0, 3, 0, 11, 1];

// Full virtual NOR after a factory boot. Inputs that resolve to the same
// selector must produce the same byte-for-byte settings image.
const FACTORY: &[(u8, &str)] = &[
    (
        0,
        "eeed5c9e30d4fe2ae62f7db0282f9c61fe73d47edb540c85abdd96905ffefba0",
    ),
    (
        1,
        "a44b872d8bae456dfd1b7013e75500e52f7d5746d44fa3766184db04b150123f",
    ),
    (
        2,
        "589debfe0066aee56144c49fabb38405a0ae6e0dd5389c67a6b6a8ff3951343d",
    ),
    (
        3,
        "b6309869b440cf099d891de8b56f9c2c4da9d550a9ac7ad97fdb515fda0853f0",
    ),
    (
        4,
        "40ff2338e6ee965665508714c5fbbe889d4497a9ade828de3033629e225b207c",
    ),
    (
        5,
        "d1516f9ea15f803bc61b02c38db35b916307afaa1e9e2682abd2bee0889a8254",
    ),
    (
        6,
        "2ed7f7c2fc09d714b2b1f6e9a86c028e8101b75cbd9a2790a48bd543e3e22d00",
    ),
    (
        7,
        "a52b29dcd978abc983236bd00ab5a996a8852d79e76bb805c2a0bec2eaa28694",
    ),
    (
        9,
        "3e29aec9de224e293590178344df443fe0612a1268048781e733ee518d8bb447",
    ),
    (
        10,
        "611a2c2d293bd1e7ab7b9b37edabf86e730c3d083cb7e4c22f6a8b3d281a4575",
    ),
    (
        11,
        "a06eadf38447d90e3e6ecb5437c193c5f6cb79354721ad5f9769771611c9190b",
    ),
];

fn verify_factory(cpu: &Cpu<'_>, input: u8) -> Result<()> {
    let selector = *SELECTORS
        .get(usize::from(input))
        .context("invalid boot input")?;
    let (_, hash) = FACTORY
        .iter()
        .find(|(id, _)| *id == selector)
        .context("invalid model selector")?;
    let (writes, transactions) = match selector {
        0 | 1 => (120_851, 2768),
        2..=4 => (119_546, 2732),
        _ => (118_821, 2712),
    };
    let nor = &cpu.get_data().nor;
    ensure!(
        num(cpu, 0xc23e_5765, 1)? == u32::from(selector)
            && nor.bus_writes == writes
            && nor.transactions == transactions
            && digest(&nor.data) == *hash,
        "first boot did not generate the V1.03 factory settings for input {input}"
    );
    Ok(())
}

pub(crate) fn defaults(images: &Images) -> Result<Vec<u8>> {
    let cpu = power_on(
        images,
        Start::Factory,
        vec![0xff; nor::CAPACITY],
        None,
        DspMode::Timeout,
    )
    .context("generating defaults")?;
    Ok(cpu.get_data().nor.data.clone())
}

fn reset_machine(images: &Images, start: Start, settings: Vec<u8>) -> Result<Cpu<'static>> {
    let program = images
        .boot
        .as_ref()
        .map_or(&[][..], |boot| boot.program.as_slice());
    let mut cpu = machine::create(nor::Nor::new(program, settings)?)?;
    map(&mut cpu, images)?;
    reset(&mut cpu, images, start).context("application reset")?;
    Ok(cpu)
}

// Exercise alternate DSP notifications in a disposable guest. Stop at
// the first sleep task before devices::start would supply a reply. Never
// pass the guest or its possibly changed settings back to a live profile.
// Return the CHIPSIG guard so the timeout test can remove it at expiry.
pub(crate) fn waiting_for_dsp(
    images: &Images,
    settings: Vec<u8>,
) -> Result<(Cpu<'static>, unicorn_engine::UcHookId)> {
    use std::{cell::Cell, rc::Rc};

    let mut cpu = reset_machine(images, Start::Cold, settings)?;
    // Observe the ARM interrupt controller's indexed enable/disable
    // writes. IRQ 30 must be armed before task 15 releases the DSP.
    let armed = Rc::new(Cell::new(false));
    let enabled = Rc::clone(&armed);
    let _ = hook(
        &mut cpu,
        HookType::MEM_WRITE,
        0xfffe_e028,
        0xfffe_e02c,
        move |cpu, _, address, width, value| {
            if value == 30 {
                ensure!(
                    address == 0xfffe_e028
                        && width == 4
                        && current(cpu)? == 15
                        && num(cpu, 0x01c1_0a3c, 4)? == 3,
                    "unexpected DSP IRQ 30 enable or disable"
                );
                enabled.set(true);
            }
            Ok(())
        },
    )?;
    // CHIPSIG_CLR at +4 is a different register. A write to CHIPSIG
    // before sampling would be evidence of an initial ARM request.
    let guard = hook(
        &mut cpu,
        HookType::MEM_WRITE,
        0x01c1_4174,
        0x01c1_4177,
        |cpu, _, _, _, _| {
            ensure!(
                cpu.get_data().devices.peer.samples > 0,
                "ARM signaled DSP before sampling"
            );
            Ok(())
        },
    )?;
    scheduler(&mut cpu)?;
    devices::install(&mut cpu, &images.dsp, None)?;
    crate::serial::install(&mut cpu)?;
    devices::run_app(&mut cpu, false)?;
    ensure!(
        armed.get() && num(&cpu, 0x01c1_0a3c, 4)? == 0x103,
        "DSP released without IRQ 30"
    );
    Ok((cpu, guard))
}

// V1.03 loads the settings mirror before the App task starts. A new
// repeater list can cause the task to replace the two DR selections on
// logical page 6. Require the guest's actual commit and its source record.
const SELECTIONS: u64 = 0xc0c0_0600;

fn selected_repeater(before: &[u8], after: &[u8], records: &[u8]) -> bool {
    // Each page holds three 80-byte repeater entries and 16 spare bytes.
    // The two 48-byte selections start at +0x90 and +0xc0.
    let Some(selection) = after.get(0x90..0xc0) else {
        return false;
    };
    before.len() == 256
        && after.len() == 256
        && before != after
        && before.get(..0x90) == after.get(..0x90)
        && before.get(0xf0..) == after.get(0xf0..)
        && after.get(0xc0..0xf0) == Some(selection)
        && selection.get(..4) != Some(&[0; 4])
        && selection.get(..4) != Some(&[0xff; 4])
        && selection
            .get(23..31)
            .is_some_and(|call| call.iter().any(u8::is_ascii_alphanumeric))
        && records
            .as_chunks::<256>()
            .0
            .iter()
            .flat_map(|page| page.as_chunks::<80>().0)
            .take(REPEATER_ENTRIES)
            .any(|entry| {
                entry.get(48..56) == selection.get(..8)
                    && entry.get(32..40) == selection.get(23..31)
            })
}

// Match only the 1,400 records verified in a full V1.03 export. Later
// pages contain other settings with overlapping callsign fields.
const REPEATER_ENTRIES: usize = 1_400;
const REPEATER_BYTES: usize = REPEATER_ENTRIES.div_ceil(3) * 256;

fn repeater_commit(cpu: &Cpu<'_>, before: &[u8]) -> Result<bool> {
    let after = cpu.mem_read_as_vec(SELECTIONS, 256)?;
    Ok(cpu.get_data().nor.committed_selection(&after)
        && selected_repeater(
            before,
            &after,
            &cpu.mem_read_as_vec(0xc0c2_a000, REPEATER_BYTES)?,
        ))
}

pub(crate) fn cold_start(
    images: &Images,
    settings: Vec<u8>,
    disk: Option<Vec<u8>>,
    dsp: DspMode,
) -> Result<Cpu<'static>> {
    power_on(images, Start::Cold, settings, disk, dsp).context("cold start")
}

pub(crate) fn power_button_start(
    images: &Images,
    settings: Vec<u8>,
    disk: Vec<u8>,
    dsp: DspMode,
) -> Result<Cpu<'static>> {
    power_on(images, Start::PowerButton, settings, Some(disk), dsp).context("power button restart")
}

fn power_on(
    images: &Images,
    start: Start,
    settings: Vec<u8>,
    disk: Option<Vec<u8>>,
    dsp: DspMode,
) -> Result<Cpu<'static>> {
    power_on_with(images, start, settings, disk, dsp, |_| Ok(()))
}

// Only the project's optional startup preview installs a display observer.
// The normal boot path retains no frames or hooks.
fn power_on_with(
    images: &Images,
    start: Start,
    settings: Vec<u8>,
    disk: Option<Vec<u8>>,
    dsp: DspMode,
    observe: impl FnOnce(&mut Cpu<'_>) -> Result<()>,
) -> Result<Cpu<'static>> {
    let factory = start == Start::Factory;
    let reply = dsp != DspMode::Timeout;
    let mut cpu = reset_machine(images, start, settings)?;
    observe(&mut cpu)?;
    let after_reset = cpu.get_data().nor.activity();
    scheduler(&mut cpu).context("RTOS startup")?;
    let selections = cpu.mem_read_as_vec(SELECTIONS, 256)?;
    devices::install(&mut cpu, &images.dsp, disk)?;
    if reply && !factory {
        crate::serial::install(&mut cpu)?;
    }
    let after_reset = if dsp == DspMode::Firmware && !factory {
        devices::run_app(&mut cpu, false)?;
        crate::peer::live::start(&mut cpu, after_reset).context("starting DSP firmware")?
    } else {
        devices::start(&mut cpu, factory, reply).context("starting peripherals")?;
        if reply && !factory {
            crate::serial::activate(&mut cpu)?;
        }
        after_reset
    };
    let nor = &cpu.get_data().nor;
    ensure!(!nor.is_pending(), "incomplete settings programming");
    if factory {
        verify_factory(&cpu, images.boot_input())?;
    } else {
        ensure!(
            nor.activity() == after_reset
                || (nor.replaced_page(after_reset) && repeater_commit(&cpu, &selections)?),
            "startup unexpectedly modified settings"
        );
        crate::display::install(&mut cpu)?;
        crate::mic::install(&mut cpu)?;
    }
    Ok(cpu)
}

pub(crate) fn startup_picture(images: &Images) -> Result<Vec<u8>> {
    use std::{cell::OnceCell, rc::Rc};
    let picture = Rc::new(OnceCell::new());
    let observer = Rc::clone(&picture);
    let cpu = power_on_with(
        images,
        Start::Cold,
        defaults(images)?,
        None,
        DspMode::Reply,
        |cpu| {
            // After reset, the first LCD memory-write command follows the
            // window selection for the 240×180 startup picture (guest tick 8).
            let _ = hook(
                cpu,
                HookType::MEM_WRITE,
                0x6400_0000,
                0x6400_0003,
                move |cpu, _, _, _, command| {
                    if command == 0x22 && observer.get().is_none() {
                        observer
                            .set(crate::display::frame(cpu)?)
                            .map_err(|_| anyhow::anyhow!("duplicate first frame"))?;
                    }
                    Ok(())
                },
            )?;
            Ok(())
        },
    )?;
    drop(cpu);
    crate::display::rgb(
        picture
            .get()
            .context("guest did not flush a startup frame")?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeater_boot_requires_matching_slots_and_source_record()
    -> Result<(), Box<dyn std::error::Error>> {
        let before = [0; 256];
        let mut after = before;
        let mut records = [0xff; 256];
        let hz = 438_500_000_u32.to_le_bytes();
        let call = b"N0LAB  B";
        // Exercise the last slot in the source page, including its stride.
        records[192..200].copy_from_slice(call);
        records[208..212].copy_from_slice(&hz);
        records[212..216].fill(0);
        for slot in after[0x90..0xf0].as_chunks_mut::<48>().0 {
            slot[..4].copy_from_slice(&hz);
            slot[23..31].copy_from_slice(call);
        }
        assert!(
            selected_repeater(&before, &after, &records),
            "valid selection"
        );
        assert!(!selected_repeater(&after, &after, &records), "no change");
        let mut full = vec![0xff; REPEATER_BYTES];
        let last = full.last_chunk_mut::<256>().context("last page")?;
        last[160..240].copy_from_slice(&records[160..240]);
        assert!(
            !selected_repeater(&before, &after, &full),
            "beyond the last slot"
        );
        let last = full.last_chunk_mut::<256>().context("last page")?;
        last[80..160].copy_from_slice(&records[160..240]);
        assert!(selected_repeater(&before, &after, &full), "last valid slot");
        for index in [0, 0x90, 0xc0, 0xf0] {
            let mut invalid = after;
            *invalid.get_mut(index).context("selection test offset")? ^= 1;
            assert!(
                !selected_repeater(&before, &invalid, &records),
                "byte {index}"
            );
        }
        records[192] ^= 1;
        assert!(
            !selected_repeater(&before, &after, &records),
            "wrong source"
        );
        Ok(())
    }
}
