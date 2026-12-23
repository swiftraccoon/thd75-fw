// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::images::digest;
use std::{
    env, fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const CYAN: [u8; 3] = [8, 194, 234];

#[test]
fn reject_invalid_recipes() -> Result<(), Box<dyn std::error::Error>> {
    for bad in [
        "",
        "theme='000000'",
        "theme='ff00ff'",
        "theme='zzzzzz'",
        "icons='ffff00'",
        "capture='yes'",
        "capture=true\nfile='/tmp/foo'",
        "capture=true\ncapture=false",
        "titles.010='Bad'",
        "titles.101='\t'",
        "titles.101=''",
        "titles.101='12345678901234567890'",
        "titles.101='A'\ntitles.101='B'",
        "titles.101='\u{e9}'",
    ] {
        let source = format!("format='{FORMAT}'\n{bad}");
        assert!(Project::parse(&source).is_err(), "accepted {bad}");
    }
    drop(Project::parse(&format!("format='{FORMAT}'\ncapture=true"))?);
    assert!(Project::parse("format='future'\ncapture=true").is_err());
    Ok(())
}

#[test]
fn portable_recipe_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let sample = Project {
        theme: Some(CYAN),
        icons: Some(Project::ORANGE),
        capture: true,
        titles: BTreeMap::from([("91A".into(), r#"New "title" \"#.into())]),
        ..Project::default()
    };
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = env::temp_dir().join(format!("thd75-project-{}-{nonce}.toml", std::process::id()));
    sample.save(&path)?;
    let previous = fs::read(&path)?;
    assert!(sample.save(&path).is_err(), "overwrote an existing file");
    assert_eq!(fs::read(&path)?, previous);
    assert_eq!(Project::read(&path)?, sample);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata()?.permissions().mode() & 0o077, 0);
    }
    fs::write(&path, vec![0; usize::try_from(LIMIT)? + 1])?;
    assert!(Project::read(&path).is_err(), "accepted oversized project");
    fs::remove_file(path)?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn reference_palettes_and_aliases() -> Result<(), Box<dyn std::error::Error>> {
    let source = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let titles = Project::menu_titles(&source)?;
    assert_eq!(titles.len(), 207);
    assert_eq!(titles.iter().map(|v| v.0.len()).sum::<usize>(), 221);
    let mut preview = Project {
        theme: Some(CYAN),
        ..Project::default()
    };
    let stock = Images::load(&source, None)?;
    let samples = preview.icon_samples(&stock)?;
    assert_eq!(samples.len(), 192 * 24 * 3);
    assert!(
        samples
            .as_chunks::<3>()
            .0
            .iter()
            .any(|[r, g, b]| *b > 200 && *g > 150 && *r < 10),
        "missing cyan icon foreground"
    );
    let mut edited = preview.load(&source, boot.as_deref())?;
    assert!(
        preview.icon_samples(&edited).is_err(),
        "preview accepted edited source"
    );
    // Independently generated with src/thd75_fw/theme/build.py. The CLI
    // theme builder always calls the second choice Orange.
    assert_eq!(
        digest(&edited.art),
        "9c47061055888dbdfae50e6209535342e35042fd4f7f1723f91dc34f7371056b"
    );
    let label = edited
        .firmware
        .get_mut(0x8798..0x879e)
        .context("missing label")?;
    assert_eq!(label, b"Custom");
    label.copy_from_slice(b"Orange");
    assert_eq!(
        digest(&edited.firmware),
        "217e9879bf0318ed791f13f62bdf786a0a4ec525a07e76f8e6ddcc8c3a7939fd"
    );
    preview.icons = Some(CYAN);
    preview.theme = Some(Project::ORANGE);
    preview.capture = true;
    let edited = preview.load(&source, boot.as_deref())?;
    assert_eq!(
        digest(&edited.art),
        "d4d07edd5048bd909b1b319ad9d35fc854dd1e591c2e04520938f0eeb6c4600c"
    );
    assert_eq!(
        digest(&edited.firmware),
        "aa22f390adc4b686fba582bee891eb5b6d774f886555412752af8d22d0c6534a"
    );
    preview.titles = BTreeMap::from([
        ("800".into(), "Settings".into()),
        ("810".into(), "Restore".into()),
    ]);
    let conflict = preview
        .load(&source, None)
        .err()
        .context("accepted a shared title conflict")?;
    assert!(conflict.to_string().contains("conflicting"), "{conflict}");
    drop(preview.titles.remove("810"));
    drop(preview.titles.insert("410".into(), "My Track".into()));
    let edited = preview.load(&source, boot.as_deref())?;
    if let Some(b) = &edited.boot {
        assert_eq!(
            b.installed.get(0x80..edited.firmware.len()),
            edited.firmware.get(0x80..)
        );
    }
    let radio = Radio::with_dsp(edited, DspMode::Reply)?;
    let titles = radio.menu_catalog()?;
    assert_eq!(titles.iter().filter(|e| e.group == "My Track").count(), 5);
    let changed: Vec<_> = titles
        .into_iter()
        .filter(|e| e.label == "Settings")
        .map(|e| e.code)
        .collect();
    assert_eq!(changed, ["800", "810"]);
    Ok(())
}

#[test]
fn strict_artwork_glyph_and_pf_fields() -> Result<(), Box<dyn std::error::Error>> {
    for bad in [
        "artwork.999='aabbcc'",
        "artwork.508='00'",
        "glyphs.8_65='aa'",
        "glyphs.8_48='ffffffffffffffffffffffffffffffff'",
        "glyphs.12_64='ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff'",
        "glyphs.8_64='00000000000000000000000000000000'",
        "logo={x=0,y=0,width=1,height=1,pixels='abcdef'}",
        "artwork.592='ocean'\nlogo={x=240,y=0,width=1,height=1,pixels='abcdef'}",
        "artwork.592='ocean'\nlogo={x=0,y=0,width=2,height=1,pixels='abcdef'}",
        "keys.945='MENU'",
        "keys.940='MENU'",
        "keys.940='Screen Capture'",
        "keys.940='0x1f'",
    ] {
        assert!(
            Project::parse(&format!("format='{FORMAT}'\n{bad}")).is_err(),
            "accepted {bad}"
        );
    }
    let mut project = Project::default();
    project.toggle_glyph("12_65", 11, 23)?;
    assert_eq!(
        project.glyphs.get("12_65").map(String::as_str),
        Some(format!("{}10", "00".repeat(47)).as_str())
    );
    assert!(
        project.toggle_glyph("12_65", 12, 23).is_err(),
        "accepted hidden column"
    );
    project.toggle_glyph("12_65", 11, 23)?;
    assert_eq!(project, Project::default());
    assert_eq!(Project::artwork_slots().count(), 130);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn project_artwork_and_glyphs_render_in_the_guest() -> Result<(), Box<dyn std::error::Error>> {
    let source = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let stock = Images::load(&source, None)?;
    let mut project = Project::default();
    for (i, [w, h]) in Project::artwork_slots() {
        let (pixels, _) = project.artwork_preview(&stock, i)?;
        assert_eq!(pixels.len(), w * h * 3);
    }
    let mut ocean = Project::default();
    for (slot, _) in Project::artwork_slots() {
        drop(ocean.artwork.insert(slot.to_string(), "ocean".into()));
    }
    drop(ocean.load(&source, None)?);
    for ch in (33..=126).filter(|n| *n != 48) {
        for width in [8, 12] {
            let key = format!("{width}_{ch}");
            assert_eq!(project.glyph(&stock, &key)?.len(), width * width * 2);
        }
    }
    // Replace the selected TX/RX tile, a sample icon, and both full-screen images.
    for (index, count) in [
        (517, 76 * 40),
        (732, 24 * 24),
        (592, 240 * 180),
        (593, 240 * 180),
    ] {
        drop(
            project
                .artwork
                .insert(index.to_string(), "ffffff".repeat(count)),
        );
    }
    // The first B in Beat Shift is a large, left-aligned ASCII cell.
    for y in 0..24 {
        for x in 0..12 {
            project.toggle_glyph("12_66", x, y)?;
        }
    }
    let edited = project.load(&source, boot.as_deref())?;
    let mut guest = Radio::with_dsp(edited, DspMode::Reply)?;
    guest.tap(crate::PanelKey::Menu)?;
    let frame = guest.screen()?.rgb;
    for y in 20..60 {
        let start = (240 * y + 5) * 3;
        assert!(
            frame
                .get(start..start + 76 * 3)
                .context("row")?
                .iter()
                .all(|b| *b == 255),
            "missing custom tile at {y}"
        );
    }
    guest.tap(crate::PanelKey::Menu)?;
    guest.select_menu("101")?;
    let title = guest.screen()?.rgb;
    assert_ne!(
        digest(&title),
        "b1903060a1311d588def280c90915e208eac864482f17b76e1cf654a28266e34"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn virtual_key_assignments_survive_the_firmware_restart() -> Result<(), Box<dyn std::error::Error>>
{
    let source = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let mut project = Project::parse(&format!(
        "format='{FORMAT}'\ncapture=true\n[keys]\n940='Screen Capture'\n941='LCD Brightness'\n942='MENU'\n943='UP'\n944='DOWN'"
    ))?;
    let stock = Images::load(&source, None)?;
    for name in Project::KEY_CHOICES {
        drop(project.keys.insert("942".into(), name.into()));
        project.verify_keys(&stock)?;
    }
    drop(project.keys.insert("942".into(), "MENU".into()));
    assert!(
        project
            .open(&source, None, DspMode::Timeout, None, 0)
            .is_err(),
        "allowed assignments in timeout mode"
    );
    let mut guest = project.open(&source, None, DspMode::Reply, None, 0)?;
    guest.tap(crate::PanelKey::Digit(9))?;
    assert_eq!(guest.sd_entries("/KENWOOD/TH-D75/CAPTURE")?.len(), 1);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn ocean_startup_reaches_the_first_lcd_flush() -> Result<(), Box<dyn std::error::Error>> {
    let source = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let project = Project::read(Path::new("../projects/ocean.toml"))?;
    let lcd = project.startup_picture(&source)?;
    assert_eq!(lcd.len(), 240 * 180 * 3);
    let (pixels, _capacity) = project.artwork_preview(&Images::load(&source, None)?, 592)?;
    // Indexed picture colors truncate to RGB565 before LCD output.
    let expected: Vec<u8> = pixels
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| {
            (((u16::from(r) >> 3) << 11) | ((u16::from(g) >> 2) << 5) | (u16::from(b) >> 3))
                .to_le_bytes()
        })
        .collect();
    let expected = crate::display::rgb(&expected)?;
    // Menu 903 overlays the original HELLO !! message on rows 155–172.
    // Check the unoccluded drawing independently and pin the entire LCD.
    assert!(
        lcd.get(..155 * 240 * 3) == expected.get(..155 * 240 * 3),
        "unexpected upper startup rows"
    );
    assert!(
        lcd.get(173 * 240 * 3..) == expected.get(173 * 240 * 3..),
        "unexpected lower startup rows"
    );
    assert_eq!(
        digest(&lcd),
        "2a6708d0115082e7ddb98ff835ad3cd68c3ef7580839d1a4ca76c0bfae1c9d3b"
    );
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn private_manifest_reproduces_the_exact_project() -> Result<(), Box<dyn std::error::Error>> {
    use crate::images::catalog::{bytes, replace};

    let source = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = env::temp_dir().join(format!("thd75-patch-{}-{nonce}.toml", std::process::id()));
    let mut project = Project::read(Path::new("../projects/ocean.toml"))?;
    drop(project.keys.insert("940".into(), "Screen Capture".into()));
    assert!(
        project.export_patch(&source, &path).is_err(),
        "dropped virtual settings in export"
    );
    project.keys.clear();
    project.export_patch(&source, &path)?;
    assert!(
        project.export_patch(&source, &path).is_err(),
        "overwrote existing manifest"
    );
    let text = fs::read_to_string(&path)?;
    fs::remove_file(&path)?;
    let doc = text.parse::<DocumentMut>()?;
    let edited = project.load(&source, None)?;
    let mut stock = Images::load(&source, None)?;
    let image = doc
        .get("sections")
        .and_then(Item::as_table)
        .and_then(|table| table.get("IMAGE_DATA"))
        .and_then(Item::as_table)
        .context("missing artwork pins")?;
    assert_eq!(
        image.get("version").and_then(Item::as_str),
        Some("1.00.02.01")
    );
    for (table, before, after) in [
        (doc.as_table(), &stock.firmware, &edited.firmware),
        (image, &stock.art, &edited.art),
    ] {
        assert_eq!(
            table.get("source_sha256").and_then(Item::as_str),
            Some(digest(before).as_str())
        );
        assert_eq!(
            table.get("result_sha256").and_then(Item::as_str),
            Some(digest(after).as_str())
        );
    }
    let mut count = 0_i64;
    for change in doc
        .get("changes")
        .and_then(Item::as_array_of_tables)
        .context("no changes")?
    {
        let data = match change.get("section").and_then(Item::as_str) {
            Some("FIRMWARE") => &mut stock.firmware,
            Some("IMAGE_DATA") => &mut stock.art,
            _ => return Err(anyhow::anyhow!("unexpected section").into()),
        };
        let start = usize::try_from(
            change
                .get("offset")
                .and_then(Item::as_integer)
                .context("missing offset")?,
        )?;
        let old = bytes(change.get("expect"))?;
        let new = bytes(change.get("value"))?;
        assert!(
            old.iter().zip(&new).all(|(a, b)| a != b),
            "included unchanged stock bytes"
        );
        count += i64::try_from(old.len())?;
        replace(data, start, &old, &new)?;
    }
    assert_eq!(
        doc.get("change_count").and_then(Item::as_integer),
        Some(count)
    );
    assert_eq!(edited.fingerprint(), stock.fingerprint());
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn png_import_is_bounded_and_portable() -> Result<(), Box<dyn std::error::Error>> {
    let source = PathBuf::from(env::var_os("THD75_SECTIONS").context("set THD75_SECTIONS")?);
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = env::temp_dir().join(format!("thd75-pixels-{}-{nonce}.png", std::process::id()));
    let recipe = path.with_extension("toml");
    let mut encoder = png::Encoder::new(
        File::options().write(true).create_new(true).open(&path)?,
        24,
        24,
    );
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[8, 194, 234, 255, 11, 22, 33, 0].repeat(24 * 12))?;
    writer.finish()?;
    let stock = Images::load(&source, None)?;
    let mut project = Project::default();
    project.import_png(&stock, 732, &path)?;
    project.import_logo(&stock, &path)?;
    let logo = project.logo.as_mut().context("missing logo")?;
    assert_eq!(logo.size(), [24, 24]);
    assert_eq!((logo.x, logo.y), (108, 78));
    logo.x = 0;
    logo.y = 0;
    let (composite, _capacity) = project.artwork_preview(&stock, 592)?;
    assert_eq!(
        composite.first_chunk::<6>(),
        Some(&[8, 194, 234, 10, 35, 82])
    );
    project.logo.as_mut().context("missing logo")?.x = 217;
    assert!(
        project.artwork_preview(&stock, 592).is_err(),
        "accepted logo beyond display"
    );
    project.logo.as_mut().context("missing logo")?.x = 0;
    assert!(
        project.import_png(&stock, 592, &path).is_err(),
        "accepted wrong dimensions"
    );
    fs::write(&path, b"not a PNG")?;
    assert!(
        project.import_png(&stock, 732, &path).is_err(),
        "accepted corrupt PNG"
    );
    fs::remove_file(path)?;
    project.save(&recipe)?;
    let imported = Project::read(&recipe)?;
    fs::remove_file(recipe)?;
    assert_eq!(imported, project);
    let (pixels, _capacity) = imported.artwork_preview(&stock, 732)?;
    assert_eq!(pixels, [8, 194, 234, 0, 0, 0].repeat(24 * 12));
    let changed = imported.load(&source, None)?;
    assert_eq!(changed.art.len(), stock.art.len());
    assert_eq!(changed.art.get(..0xda8), stock.art.get(..0xda8));
    let image = super::super::hex(
        &(0..24 * 24)
            .flat_map(|v: u16| [v.to_le_bytes()[0], v.to_le_bytes()[1], 123])
            .collect::<Vec<_>>(),
    );
    drop(project.artwork.insert("732".into(), image));
    assert!(project.load(&source, None).is_err(), "accepted >256 colors");
    Ok(())
}
