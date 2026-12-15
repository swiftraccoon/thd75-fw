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
        (0x01e2_6048, 0x1d),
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
            let elapsed = cpu.get_data().delays.wrapping_add(1000);
            cpu.get_data_mut().delays = elapsed;
            word(cpu, address, elapsed)
        },
    )?;
    Ok(())
}

fn reset(cpu: &mut Cpu<'_>, images: &Images, factory: bool) -> Result<()> {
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
        boot::handoff(cpu, &rom.program, &rom.installed).context("stage 0 handoff")?;
        run(cpu, 0xc018_0c28, MAIN)?;
    } else {
        nor::attach(cpu)?;
        // Match the five status bytes observed at handoff and the modeled copy tail.
        cpu.mem_write(0xffff_1ffb, &[0, 0, 255, 0, 0])?;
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
    let expected = if factory { (145, 4) } else { (0, 0) };
    ensure!(
        !nor.is_pending() && (nor.bus_writes, nor.transactions) == expected,
        "unexpected reset settings traffic"
    );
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

pub(crate) fn defaults(images: &Images) -> Result<Vec<u8>> {
    let cpu = power_on(images, None, None, DspMode::Timeout).context("generating defaults")?;
    Ok(cpu.get_data().nor.data.clone())
}

pub(crate) fn cold_start(
    images: &Images,
    settings: Vec<u8>,
    disk: Option<Vec<u8>>,
    dsp: DspMode,
) -> Result<Cpu<'static>> {
    let mut cpu = power_on(images, Some(settings), disk, dsp).context("cold start")?;
    crate::display::install(&mut cpu)?;
    crate::mic::install(&mut cpu)?;
    Ok(cpu)
}

fn power_on(
    images: &Images,
    settings: Option<Vec<u8>>,
    disk: Option<Vec<u8>>,
    dsp: DspMode,
) -> Result<Cpu<'static>> {
    let factory = settings.is_none();
    let reply = dsp == DspMode::Reply;
    let settings = settings.unwrap_or_else(|| vec![0xff; nor::CAPACITY]);
    let program = images
        .boot
        .as_ref()
        .map_or(&[][..], |boot| boot.program.as_slice());
    let mut cpu = machine::create(nor::Nor::new(program, settings)?)?;
    map(&mut cpu, images)?;
    reset(&mut cpu, images, factory).context("application reset")?;
    scheduler(&mut cpu).context("RTOS startup")?;
    devices::install(&mut cpu, &images.dsp, disk)?;
    if reply && !factory {
        crate::serial::install(&mut cpu)?;
    }
    devices::start(&mut cpu, factory, reply).context("starting peripherals")?;
    if reply && !factory {
        crate::serial::activate(&mut cpu)?;
    }
    let nor = &cpu.get_data().nor;
    ensure!(!nor.is_pending(), "incomplete settings programming");
    if factory {
        ensure!(
            nor.bus_writes == 118_821
                && nor.transactions == 2712
                && digest(&nor.data)
                    == "3e29aec9de224e293590178344df443fe0612a1268048781e733ee518d8bb447",
            "first boot did not generate the V1.03 factory settings"
        );
    } else {
        ensure!(
            nor.bus_writes == 0,
            "startup unexpectedly modified settings"
        );
    }
    Ok(cpu)
}
