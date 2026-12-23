// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Compare the ARM926 translation tables with guest loads after V1.03 reset.

use crate::machine::{self, Cpu, cp15, num, run};
use crate::{Images, nor, startup};
use anyhow::{Context, Result, bail};
use std::{collections::BTreeMap, env, path::Path};
use unicorn_engine::{Prot, RegisterARM as Reg, uc_error};

// Each 4 KiB virtual page maps to a physical page and both descriptor flags.
type Pages = BTreeMap<u32, (u32, u32, u32)>;

fn pages(cpu: &Cpu<'_>, table: u32) -> Result<Pages> {
    let mut pages = Pages::new();
    for index in 0..4096 {
        let first = num(cpu, u64::from(table + 4 * index), 4)?;
        if first == 0 {
            continue;
        }
        let base = index << 20;
        if first & 3 == 2 {
            // A section descriptor covers a full MiB.
            for offset in (0..0x10_0000).step_by(4096) {
                let physical = (first & !0xf_ffff) | offset;
                assert!(
                    pages
                        .insert(base + offset, (physical, first & 0xf_ffff, 0))
                        .is_none()
                );
            }
            continue;
        }
        assert_eq!(first & 3, 1, "expected coarse table at {base:#010x}");
        for slot in 0..256 {
            let address = (first & !1023) + 4 * slot;
            let leaf = num(cpu, u64::from(address), 4)?;
            if leaf == 0 {
                continue;
            }
            let mask = match leaf & 3 {
                1 => 0xffff, // 64 KiB large page
                2 => 0xfff,  // 4 KiB small page
                _ => bail!("unexpected leaf {leaf:#010x} at {address:#010x}"),
            };
            let va = base + 4096 * slot;
            let physical = (leaf & !mask) | (va & mask);
            assert!(
                pages
                    .insert(va, (physical, first & 1023, leaf & mask))
                    .is_none()
            );
        }
    }
    Ok(pages)
}

fn check(images: &Images, selector: u8) -> Result<Pages> {
    let mut cpu = machine::create(nor::Nor::new(&[], vec![0xff; nor::CAPACITY])?)?;
    startup::map(&mut cpu, images)?;
    cpu.mem_write(0xffff_1ffb, &[selector])?;
    run(&mut cpu, 0xc000_0000, 0xc018_0c28)?;

    let registers = cp15(&cpu)?;
    assert_eq!(registers, [0x5307d, 0xc3e0_0000, 0x5555_5555]);
    let mut mapping = pages(&cpu, registers[1])?;
    assert_eq!(mapping.get(&0xc000_0000), Some(&(0xc000_0000, 0xc1a, 0)));
    assert_eq!(mapping.get(&0xffff_0000), Some(&(0xffff_0000, 0x11, 0xffa)));

    // Execute exactly the IRQ vector instruction copied by the guest.
    assert_eq!(cpu.mem_read_as_vec(0xffff_0000, 64)?, images.vectors()?);
    cpu.mem_protect(0xffff_0000, 4096, Prot::ALL)?;
    cpu.emu_start(0xffff_0018, 0xc00a_4e5c, 0, 1)?;
    assert_eq!(cpu.reg_read(Reg::PC)?, 0xc00a_4e5c);
    assert_eq!(cpu.reg_read(Reg::CPSR)? & 0x1f, 0x13);

    // Use the stock Thumb STR R1,[R0] and LDR R1,[R0,#12] instructions.
    cpu.reg_write(Reg::R0, 0xc150_000c)?;
    cpu.reg_write(Reg::R1, 0x2175_6d4d)?;
    run(&mut cpu, 0xc006_d229, 0xc006_d22a)?;
    assert_eq!(num(&cpu, 0xc150_000c, 4)?, 0x2175_6d4d);
    cpu.reg_write(Reg::R0, 0)?;
    cpu.reg_write(Reg::R1, 0)?;
    let missing = if selector == 0 {
        assert_eq!(mapping.remove(&0), Some((0xc150_0000, 0x11, 0xaaa)));
        run(&mut cpu, 0xc006_d223, 0xc006_d224)?;
        assert_eq!(cpu.reg_read(Reg::R1)?, 0x2175_6d4d);
        0xf000_0000
    } else {
        0
    };
    assert!(!mapping.contains_key(&0));
    assert!(!mapping.contains_key(&0xf000_0000));

    // A physical page exists here. The guest still needs a valid descriptor.
    cpu.mem_map(missing, 4096, Prot::READ)?;
    assert_eq!(num(&cpu, missing + 12, 4)?, 0);
    cpu.reg_write(Reg::R0, missing)?;
    assert_eq!(
        cpu.emu_start(0xc006_d223, 0xc006_d224, 0, 1),
        Err(uc_error::EXCEPTION),
        "selector {selector:#04x}, virtual base {missing:#010x}"
    );
    assert_eq!(cpu.reg_read(Reg::PC)?, 0xc006_d222);
    Ok(mapping)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn reset_translations_and_high_irq_vector() -> Result<(), Box<dyn std::error::Error>> {
    let dir = env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?;
    let images = Images::load(Path::new(&dir), None)?;
    let common = check(&images, 0)?;
    assert_eq!(common.len(), 33_704);
    for (&va, &(physical, _, _)) in &common {
        assert_eq!(va, physical, "expected identity mapping at {va:#010x}");
    }
    for selector in [1, 0xff] {
        let alternate = check(&images, selector)?;
        assert_eq!(alternate.len(), common.len());
        for (va, entry) in &common {
            assert_eq!(
                alternate.get(va),
                Some(entry),
                "selector {selector:#04x} at {va:#010x}"
            );
        }
    }
    Ok(())
}
