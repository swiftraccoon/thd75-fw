// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! Test sensing and retuning as separate observations of stock V1.03.

use super::*;
use crate::Key;
use anyhow::Context;
use std::{env, path::PathBuf};

fn stock() -> Result<Radio> {
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    Radio::open(&dir, boot.as_deref(), None, DspMode::Reply, None)
}

#[test]
fn modeled_noise_falls_as_signal_rises() -> Result<(), Box<dyn std::error::Error>> {
    let levels = [0, 1, 64, 127, 255].map(noise);
    let first = levels.first().context("missing noise level")?;
    assert_eq!(*first, 127, "noise model");
    assert_eq!(levels, [127, 126, 63, 0, 0], "noise model");
    Ok(())
}

fn choose(radio: &mut Radio, code: &str, steps: u8) -> Result<()> {
    radio.select_menu(code)?;
    radio.press(Key::Enter)?;
    for _ in 0..steps {
        radio.press(Key::Down)?;
    }
    radio.press(Key::Enter)?;
    radio.press(Key::Menu)
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn carrier_resume_uses_the_guest_timer() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    choose(&mut r, "130", 1)?;
    r.set_signal(144_075_000, 128)?;
    r.start_scan()?;
    assert_eq!(r.scan_modes()?, [1, 0]);
    assert!(r.start_scan().is_err(), "duplicate scan accepted");
    r.advance(26)?;
    assert_eq!(r.frequency_hz()?, 144_075_000);
    assert_eq!(r.signal_levels()?, [128, 0]);
    assert_eq!(r.squelch_open()?, [true, false]);
    r.clear_signals()?;
    assert_eq!(r.squelch_open()?, [false, false]);
    r.advance(170)?;
    assert_eq!(r.frequency_hz()?, 144_075_000);
    r.advance(50)?;
    assert!(r.frequency_hz()? > 144_075_000, "scan did not resume");
    r.stop_scan()?;
    assert_eq!(r.scan_modes()?, [0, 0]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn memory_seek_ends_at_the_signaled_channel() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    choose(&mut r, "130", 2)?;
    r.store_memory(12)?;
    r.tune(145_500)?;
    r.store_memory(24)?;
    r.recall_memory(12)?;
    r.set_signal(145_500_000, 128)?;
    r.start_scan()?;
    assert_eq!(r.scan_modes()?, [4, 0]);
    r.advance(30)?;
    assert_eq!(r.frequency_hz()?, 145_500_000);
    assert_eq!(r.memory_channel()?, Some(24));
    assert_eq!(r.squelch_open()?, [true, false]);
    assert_eq!(r.scan_modes()?, [0, 0]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn receiver_inputs_follow_frequencies_and_survive_restart() -> Result<(), Box<dyn std::error::Error>>
{
    let mut r = stock()?;
    assert!(!r.cpu.get_data().devices.peer.receivers_ready);
    assert_eq!(r.receiver_frequencies()?, [144_000_000, 430_000_000]);
    assert!(r.set_signal(0, 127).is_err(), "accepted a zero frequency");
    assert!(r.stop_scan().is_err(), "unexpected active scan");
    r.set_signal(144_000_000, 10)?;
    assert!(r.cpu.get_data().devices.peer.receivers_ready);
    assert_eq!(r.signal_levels()?, [10, 0]);
    assert_eq!(r.squelch_open()?, [false, false]);
    r.set_signal(144_000_000, 128)?;
    r.set_signal(430_000_000, 145)?;
    assert_eq!(r.squelch_open()?, [true, true]);
    assert!(
        r.receiver_samples(20, 30).is_err(),
        "raw inputs replaced signals"
    );
    r.power_cycle()?;
    assert_eq!(r.signal_levels()?, [128, 145]);
    assert_eq!(r.squelch_open()?, [true, true]);
    r.turn(1)?;
    r.advance(10)?;
    assert_eq!(r.signal_levels()?, [0, 145]);
    assert_eq!(r.squelch_open()?, [false, true]);
    r.set_signal(430_000_000, 0)?;
    assert_eq!(r.signals().len(), 1);
    assert_eq!(r.squelch_open()?, [false, false]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn priority_checks_band_b_then_restores_control() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    assert_eq!(r.priority_frequency_hz()?, None);
    r.tap(PanelKey::Ab)?;
    r.store_priority()?;
    assert_eq!(r.priority_frequency_hz()?, Some(430_000_000));
    r.tune(433_500)?;
    r.store_priority()?;
    assert_eq!(r.priority_frequency_hz()?, Some(433_500_000));
    assert!(r.store_memory(1100).is_err());
    assert!(r.recall_memory(1100).is_err());
    assert!(r.clear_memory(1100).is_err());
    r.tune(430_000)?;
    r.tap(PanelKey::Ab)?;
    choose(&mut r, "134", 1)?;
    assert!(r.priority_enabled()?, "priority setting missing");
    r.set_signal(433_500_000, 128)?;
    r.advance(270)?;
    assert_eq!(r.active_band()?, 'A');
    assert_eq!(r.receiver_frequencies()?, [144_000_000, 430_000_000]);
    r.advance(40)?;
    assert_eq!(r.active_band()?, 'B');
    assert_eq!(r.frequency_hz()?, 433_500_000);
    assert_eq!(r.squelch_open()?, [false, true]);
    r.clear_signals()?;
    r.advance(320)?;
    assert_eq!(r.active_band()?, 'A');
    assert_eq!(r.receiver_frequencies()?, [144_000_000, 430_000_000]);
    r.reload()?;
    assert!(r.priority_enabled()?, "priority did not survive reload");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn active_carriers_allow_card_and_capture_after_restart() -> Result<(), Box<dyn std::error::Error>>
{
    let mut r = stock()?;
    let pf = crate::MicKey::Pf1;
    r.set_signal(144_000_000, 128)?;
    r.assign_capture(pf)?;
    r.remount()?;
    assert!(r.capture(pf)?.starts_with(b"BM"));
    r.reload()?;
    r.remount()?;
    assert_eq!(r.signal_levels()?, [128, 0]);
    assert_eq!(r.squelch_open()?, [true, false]);
    assert!(r.capture(pf)?.starts_with(b"BM"));
    r.power_cycle()?;
    assert_eq!(r.signal_levels()?, [128, 0]);
    assert_eq!(r.squelch_open()?, [true, false]);
    assert!(r.capture(pf)?.starts_with(b"BM"));
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn active_scan_does_not_consume_shortcuts() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    let pf = crate::MicKey::Pf1;
    r.assign_capture(pf)?;
    r.set_signal(144_075_000, 128)?;
    r.start_scan()?;
    let interrupts = r.cpu.get_data().devices.key_irqs;
    assert!(r.store_memory(12).is_err());
    assert!(r.store_priority().is_err());
    assert!(r.tune(145_500).is_err());
    assert!(r.select_menu("130").is_err());
    assert!(r.remount().is_err());
    assert!(r.export_config().is_err());
    assert_eq!(r.cpu.get_data().devices.key_irqs, interrupts);
    assert!(r.capture(pf)?.starts_with(b"BM"));
    assert_eq!(r.scan_modes()?, [1, 0]);
    r.advance(40)?;
    assert_eq!(r.frequency_hz()?, 144_075_000);
    assert!(r.capture(pf)?.starts_with(b"BM"));
    r.stop_scan()?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn mhz_and_call_follow_the_physical_switches() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    for (key, mode) in [(PanelKey::Star, 3), (PanelKey::Digit(3), 5)] {
        r.hold(key, 101)?;
        assert_eq!(r.scan_modes()?, [mode, 0]);
        r.advance(8)?;
        r.stop_scan()?;
        assert_eq!(r.scan_modes()?, [0, 0]);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn default_time_resume_moves_b_past_a_continuous_signal() -> Result<(), Box<dyn std::error::Error>>
{
    let mut r = stock()?;
    r.tap(PanelKey::Ab)?;
    r.set_signal(430_150_000, 128)?;
    r.start_scan()?;
    assert_eq!(r.scan_modes()?, [0, 1]);
    r.advance(30)?;
    assert_eq!(r.frequency_hz()?, 430_150_000);
    assert_eq!(r.squelch_open()?, [false, true]);
    r.advance(450)?;
    assert_eq!(r.frequency_hz()?, 430_150_000);
    r.advance(60)?;
    assert!(r.frequency_hz()? > 430_150_000);
    assert_eq!(r.signal_levels()?, [0, 0]);
    r.stop_scan()?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn timed_stations_follow_guest_ticks() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    let before = r.telemetry().ticks;
    for (delay, hz) in [(0, 1), (1, 0), (u32::MAX, 1)] {
        assert!(
            r.schedule_signal(delay, hz, 1).is_err(),
            "invalid schedule accepted"
        );
    }
    let (a, b) = (144_000_000, 430_000_000);
    r.schedule_signal(24, b, 0)?;
    r.schedule_signal(4, a, 12)?;
    r.schedule_signal(4, b, 155)?;
    r.schedule_signal(4, a, 128)?;
    r.schedule_signal(44, a, 0)?;
    assert_eq!(r.telemetry().ticks, before);
    assert_eq!(
        r.signal_schedule(),
        [(4, a, 128), (4, b, 155), (24, b, 0), (44, a, 0)]
    );
    assert!(
        r.receiver_samples(0, 0).is_err(),
        "conflicting raw input accepted"
    );
    r.advance(3)?;
    assert_eq!(r.signal_levels()?, [0, 0]);
    r.advance(1)?;
    assert_eq!(r.signal_levels()?, [128, 155]);
    assert_eq!(r.signal_schedule(), [(20, b, 0), (40, a, 0)]);
    r.advance(10)?;
    assert_eq!(r.meter_samples()?, [128, 155]);
    assert_eq!(r.squelch_open()?, [true, true]);
    r.advance(20)?;
    assert_eq!(r.meter_samples()?, [128, 0]);
    assert_eq!(r.squelch_open()?, [true, false]);
    r.advance(20)?;
    assert_eq!(r.meter_samples()?, [0, 0]);
    assert_eq!(r.squelch_open()?, [false, false]);
    assert_eq!(r.telemetry().ticks, before + 54);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn battery_reaches_the_adc_and_menu_922() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    r.select_menu("922")?;
    r.press(Key::Enter)?;
    assert_eq!(r.battery_sample()?, 0);
    let low = r.frame_digest()?;
    r.set_battery_sample(120)?;
    r.advance(120)?;
    assert_eq!(r.battery_sample()?, 120);
    assert_eq!(r.squelch_open()?, [false, false]);
    assert_eq!(r.screen()?.code.as_deref(), Some("922"));
    assert_ne!(low, r.frame_digest()?);
    r.press(Key::Menu)?;
    r.set_signal(144_000_000, 128)?;
    assert_eq!(r.battery_sample()?, 120);
    assert_eq!(r.meter_samples()?, [128, 0]);
    r.clear_signals()?;
    r.receiver_samples(0, 0)?;
    r.set_battery_sample(130)?;
    assert_eq!(r.squelch_open()?, [true, true]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn gps_position_comes_from_the_guest_parser() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    let before = r.rtc_time()?;
    let received = r.telemetry().uart_received;
    assert_eq!(r.gps_position()?, None);
    assert!(r.gps_fix(i32::MIN, 0).is_err(), "invalid fix accepted");
    assert_eq!(r.telemetry().uart_received, received);
    for (lat, lon) in [
        (40_101_222, -76_222_333),
        (-37_500_000, 151_125_000),
        (-90_000_000, 180_000_000),
        (0, 0),
    ] {
        r.gps_fix(lat, lon)?;
        assert_eq!(r.gps_position()?, Some((lat, lon)));
        r.gps_lost()?;
        assert_eq!(r.gps_position()?, None);
        assert_eq!(r.rtc_time()?, before);
    }
    let [uart0, uart1] = r.telemetry().uart_received;
    assert_eq!(uart0, received[0]);
    assert!(uart1 > 1024, "did not exercise guest ring wrap");
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn tone_key_changes_the_arms_receive_requests_independently()
-> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    r.set_signal(144_000_000, 128)?;
    r.set_signal(430_000_000, 128)?;
    let tone = PanelKey::Digit(8);
    r.tap(tone)?;
    r.tap(tone)?;
    r.advance(10)?;
    assert_eq!(r.dsp_tone_requests()?.map(|(mode, _)| mode), [1, 0]);
    r.tap(tone)?;
    r.tap(PanelKey::Ab)?;
    r.tap(tone)?;
    r.tap(tone)?;
    r.advance(10)?;
    assert_eq!(r.dsp_tone_requests()?, [(2, 0), (1, 8)]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn schedules_rewind_and_cancel_independently_of_active_carriers()
-> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    r.set_signal(144_000_000, 128)?;
    r.schedule_signal(6, 144_000_000, 0)?;
    let snapshot = r.snapshot()?;
    r.advance(16)?;
    assert_eq!(r.squelch_open()?, [false, false]);
    r.rewind(&snapshot)?;
    assert_eq!(r.signal_schedule(), [(6, 144_000_000, 0)]);
    r.cancel_schedule();
    r.advance(16)?;
    assert_eq!(r.squelch_open()?, [true, false]);
    r.schedule_signal(10, 430_000_000, 150)?;
    r.clear_signals()?;
    assert!(r.signal_schedule().is_empty(), "clear left pending events");
    assert_eq!(r.signal_levels()?, [0, 0]);
    Ok(())
}

#[test]
fn tone_modes_and_labels_are_unambiguous() -> Result<(), Box<dyn std::error::Error>> {
    for tone in [Tone::Off, Tone::Ctcss(8), Tone::Dcs(0), Tone::Dcs(255)] {
        assert_eq!(tone.to_string().parse::<Tone>()?, tone);
    }
    for invalid in ["CTCSS", "8", "c256", "d-1", "Off", "c", ""] {
        assert!(invalid.parse::<Tone>().is_err(), "{invalid}");
    }
    let mut station = Station::carrier(1, 128);
    assert!(station.schedule_for(1, &mut []).is_err(), "empty broadcast");
    for name in ["  x", "x ", "test\nscript", "012345678901234567890"] {
        station.name = name.into();
        assert!(station.validate().is_err(), "{name}");
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn stations_drive_two_independent_guest_tone_gates() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    let tone = PanelKey::Digit(8);
    let mut station = Station {
        hz: 144_000_000,
        name: "Ridge".into(),
        tone: Tone::Ctcss(8),
        level: 128,
    };
    r.set_station(station.clone())?;
    assert_eq!(r.tone_matches()?, [None, None]);
    r.tap(tone)?;
    r.tap(tone)?;
    r.advance(10)?;
    assert_eq!(r.dsp_tone_requests()?, [(1, 8), (0, 0)]);
    assert_eq!(r.tone_matches()?, [Some(true), None]);
    let count = r.telemetry().dsp_replies;
    r.advance(40)?;
    assert_eq!(r.telemetry().dsp_replies, count);
    station.tone = Tone::Ctcss(9);
    r.set_station(station.clone())?;
    assert_eq!(r.tone_matches()?, [Some(false), None]);
    assert_eq!(r.squelch_open()?, [true, false]);
    r.tap(tone)?;
    r.tap(PanelKey::Ab)?;
    r.tap(tone)?;
    r.tap(tone)?;
    station.tone = Tone::Dcs(0);
    let mut b = station.clone();
    b.hz = 430_000_000;
    b.name = "Creek".into();
    b.tone = Tone::Ctcss(8);
    r.schedule_station(10, station.clone())?;
    r.schedule_station(10, b.clone())?;
    r.advance(20)?;
    assert_eq!(r.stations(), [station.clone(), b.clone()]);
    assert_eq!(r.tone_matches()?, [Some(true), Some(true)]);
    b.tone = Tone::Dcs(8);
    r.set_station(b.clone())?;
    assert_eq!(r.tone_matches()?, [Some(true), Some(false)]);
    assert_eq!(r.meter_samples()?, [128, 128]);
    assert_eq!(r.telemetry().dsp_last_status, None);
    r.dsp_status_value(1)?;
    assert_eq!(r.telemetry().dsp_last_status, Some(1));
    r.power_cycle()?;
    assert_eq!(r.stations(), [station, b]);
    r.clear_signals()?;
    assert_eq!(r.tone_matches()?, [None, None]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn route_and_station_rewind_at_the_same_deadline() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    let first = Some((40_100_000, -76_200_000));
    let second = Some((40_101_000, -76_200_000));
    for (delay, fix) in [(0, first), (u32::MAX, None), (2, Some((90_000_001, 1)))] {
        assert!(r.schedule_gps(delay, fix).is_err(), "invalid waypoint");
    }
    r.schedule_gps(10, None)?;
    r.schedule_gps(10, first)?;
    r.schedule_gps(20, second)?;
    r.schedule_gps(30, None)?;
    let station = Station {
        hz: 144_000_000,
        level: 133,
        name: "Ridge".into(),
        tone: Tone::Ctcss(8),
    };
    r.schedule_station(10, station.clone())?;
    let snapshot = r.snapshot()?;
    for pass in 0..2 {
        if pass > 0 {
            r.rewind(&snapshot)?;
        }
        assert_eq!(r.station_schedule(), [(10, station.clone())]);
        r.advance(9)?;
        assert_eq!(r.gps_position()?, None);
        assert_eq!(r.gps_schedule(), [(1, first), (11, second), (21, None)]);
        r.advance(1)?;
        assert_eq!(r.gps_position()?, first);
        assert_eq!(r.stations(), std::slice::from_ref(&station));
        r.advance(10)?;
        assert_eq!(r.gps_position()?, second);
        assert_eq!(r.meter_samples()?, [133, 0]);
        if pass == 1 {
            r.cancel_route();
            r.advance(10)?;
            assert_eq!(r.gps_position()?, second);
        } else {
            r.advance(10)?;
            assert_eq!(r.gps_position()?, None);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn station_schedule_is_relative_to_each_receiver() -> Result<(), Box<dyn std::error::Error>> {
    let mut a = stock()?;
    let mut b = stock()?;
    b.turn(1)?;
    let station = Station::carrier(144_000_000, 128);
    assert!(
        station
            .schedule_for(u32::MAX - a.telemetry().ticks, &mut [&mut a, &mut b])
            .is_err(),
        "timer overflow accepted"
    );
    assert!(
        a.station_schedule().is_empty(),
        "partially scheduled a broadcast"
    );
    station.schedule_for(2, &mut [&mut a, &mut b])?;
    a.advance(12)?;
    b.advance(12)?;
    assert_eq!(a.stations(), b.stations());
    assert_eq!(a.meter_samples()?, [128, 0]);
    assert_eq!(b.meter_samples()?, [0, 0]);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn aprs_position_reaches_the_station_decoder() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    let list = PanelKey::Digit(5);
    assert!(!r.aprs_ready()?);
    let before = r.telemetry();
    assert!(
        r.aprs_position("N0CALL", 40_100_000, -76_200_000).is_err(),
        "APRS input accepted while off"
    );
    assert_eq!(r.telemetry(), before);
    r.tap(PanelKey::Function)?;
    r.tap(list)?;
    assert!(r.aprs_ready()?);
    let home = r.frame_digest()?;
    let before = r.telemetry();
    r.aprs_position("N0CALL", 40_100_000, -76_200_000)?;
    assert_eq!(r.telemetry().dsp_replies, before.dsp_replies + 1);
    assert_eq!(r.telemetry().uart_received, before.uart_received);
    // 0xC008C380 fills the station record, with coordinates at +48.
    let station = 0xc23e_0eec;
    assert_eq!(r.cpu.mem_read_as_vec(station, 6)?, b"N0CALL");
    assert_eq!(
        r.cpu.mem_read_as_vec(station + 48, 8)?,
        [40, 6, 0, 0, 76, 12, 0, 0]
    );
    assert_eq!(r.cpu.mem_read_as_vec(station + 56, 15)?, b"Virtual station");
    assert_ne!(r.frame_digest()?, home);
    r.tap(list)?;
    assert_eq!(r.frame_digest()?, home);
    r.tap(list)?;
    assert_eq!(r.screen()?.state, View::Panel);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn aprs_reports_update_the_stored_station_list() -> Result<(), Box<dyn std::error::Error>> {
    let mut r = stock()?;
    r.tap(PanelKey::Function)?;
    r.tap(PanelKey::Digit(5))?;
    let home = r.frame_digest()?;
    let mut report = |line: &str| -> Result<()> {
        line.parse::<AprsReport>()?.receive_for(&mut [&mut r])?;
        assert_ne!(r.frame_digest()?, home, "missing popup for {line}");
        r.tap(PanelKey::Digit(5))?;
        assert_eq!(r.frame_digest()?, home, "after dismissing {line}");
        Ok(())
    };
    report("aprs:N0CALL:move:40100000:-76200000:90:12")?;
    report("aprs:WXTEST:weather:40100000:-76200000:-3:270:12:16")?;
    report("aprs:N0CALL:move:40140000:-76200000:150:24")?;
    report("aprs:LAB:object:40100000:-76200000:Ridge")?;
    report("aprs:TEL:telemetry:22:23:45:67:89:101:11001001")?;
    // Slot zero is updated in place despite the intervening WX event.
    let mobile = 0xc0c1_5100;
    assert_eq!(r.cpu.mem_read_as_vec(mobile + 20, 4)?, [150, 0, 24, 0]);
    assert_eq!(
        r.cpu.mem_read_as_vec(mobile + 48, 8)?,
        [40, 8, 0xa0, 0x0f, 76, 12, 0, 0]
    );
    let wx = mobile + 256;
    assert_eq!(r.cpu.mem_read_as_vec(wx + 28, 6)?, [253, 255, 14, 1, 12, 0]);
    let telemetry = mobile + 3 * 256;
    assert_eq!(
        r.cpu.mem_read_as_vec(telemetry + 56, 34)?,
        b"T#022,023,045,067,089,101,11001001"
    );
    let stations = r.aprs_station_list()?;
    assert_eq!(stations, ["TEL", "Ridge", "N0CALL", "WXTEST"]);
    r.reload()?;
    assert_eq!(r.aprs_station_list()?, stations);
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn aprs_two_receivers_filter_the_same_message_and_ack() -> Result<(), Box<dyn std::error::Error>> {
    let mut a = stock()?;
    let mut b = stock()?;
    a.select_menu("500")?;
    a.press(Key::Enter)?;
    a.set_text_draft("K1ABC")?;
    a.save_edit()?;
    a.press(Key::Menu)?;
    let enable = |r: &mut Radio| -> Result<()> {
        r.tap(PanelKey::Function)?;
        r.tap(PanelKey::Digit(5))
    };
    enable(&mut a)?;
    let before = a.telemetry();
    let message: AprsReport = "aprs:N0CALL:message:K1ABC:12345:Hello friend".parse()?;
    assert!(
        message.receive_for(&mut [&mut a, &mut b]).is_err(),
        "second receiver is off"
    );
    assert_eq!(a.telemetry(), before);
    enable(&mut b)?;
    let home = a.frame_digest()?;
    message.receive_for(&mut [&mut a, &mut b])?;
    assert_ne!(a.frame_digest()?, home);
    let received = a.aprs_message_list()?;
    assert_eq!(
        received,
        [AprsMessage {
            source: "N0CALL".into(),
            id: "12345".into(),
            text: "Hello friend".into()
        }]
    );
    assert!(
        b.aprs_message_list()?.is_empty(),
        "unaddressed message in history"
    );
    a.tap(PanelKey::Digit(5))?;
    let ack: AprsReport = "aprs:N0CALL:ack:K1ABC:12345".parse()?;
    ack.receive_for(&mut [&mut a, &mut b])?;
    // An incoming ACK can display even without a matching outgoing row.
    assert_eq!(a.cpu.mem_read_as_vec(0xc23e_2e78 + 33, 8)?, b"ack12345");
    assert_eq!(a.aprs_message_list()?, received);
    a.tap(PanelKey::Digit(5))?;
    a.tap(PanelKey::Digit(4))?;
    assert_eq!(a.screen()?.state, View::Panel);
    a.advance(100)?;
    assert!(!a.aprs_ready()?, "numbered message left the receiver busy");
    let busy = a.telemetry();
    assert!(
        ack.receive_for(&mut [&mut a]).is_err(),
        "accepted while busy"
    );
    assert_eq!(a.telemetry(), busy);
    a.reload()?;
    assert_eq!(a.aprs_message_list()?, received);
    enable(&mut a)?;
    let plain: AprsReport = "aprs:LAB:message:K1ABC::Follow up".parse()?;
    plain.receive_for(&mut [&mut a])?;
    a.tap(PanelKey::Digit(5))?;
    a.advance(100)?;
    assert!(a.aprs_ready()?, "plain text should allow another report");
    assert_eq!(
        a.aprs_message_list()?.first(),
        Some(&AprsMessage {
            source: "LAB".into(),
            id: String::new(),
            text: "Follow up".into()
        })
    );
    ack.receive_for(&mut [&mut a])?;
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dstar_direct_calls_reach_both_bands_and_history() -> Result<(), Box<dyn std::error::Error>> {
    for (band, hz) in [('A', 144_000_000), ('B', 430_000_000)] {
        let mut r = stock()?;
        let report = DstarReport::new(band, "N0CALL", "D75", "Hello from the lab!")?;
        if band == 'B' {
            r.tap(PanelKey::Ab)?;
        }
        r.set_signal(hz, 128)?;
        let before = r.telemetry();
        assert!(
            report.receive_for(&mut [&mut r]).is_err(),
            "DV accepted on FM"
        );
        assert_eq!(r.telemetry(), before);
        r.clear_signals()?;
        r.tap(PanelKey::Mode)?;
        assert_eq!(r.dstar_ready()?, [false, false]);
        r.set_signal(hz, 128)?;
        assert_eq!(r.dstar_ready()?, [band == 'A', band == 'B']);
        let home = r.frame_digest()?;
        let before = r.telemetry();
        report.receive_for(&mut [&mut r])?;
        assert_eq!(r.telemetry().dsp_replies, before.dsp_replies + 4);
        assert_ne!(r.frame_digest()?, home);
        // A2 closes the call and writes a 128-byte DV history record.
        let first = 0xc0c2_0000;
        assert_eq!(num(&r.cpu, first + 4, 4)?, hz);
        assert_eq!(r.cpu.mem_read_as_vec(first + 8, 12)?, b"N0CALL  D75 ");
        assert_eq!(
            r.cpu.mem_read_as_vec(first + 50, 20)?,
            b"Hello from the lab! "
        );
        r.tap(PanelKey::Left)?;
        let next = DstarReport::new(band, "K2ABC", "", "Short text")?;
        next.receive_for(&mut [&mut r])?;
        assert_eq!(r.cpu.mem_read_as_vec(first + 128 + 8, 8)?, b"K2ABC   ");
        assert_eq!(r.cpu.mem_read_as_vec(first + 128 + 50, 10)?, b"Short text");
        r.tap(PanelKey::Left)?;
        r.select_menu("600")?;
        r.press(Key::Enter)?;
        assert_eq!(r.screen()?.state, View::Panel);
    }
    Ok(())
}

#[test]
#[ignore = "requires local V1.03 sections"]
fn dsp_edits_reject_shared_events_before_delivery() -> Result<(), Box<dyn std::error::Error>> {
    // Use a second guest with invalid APRS and DV-close builders.
    // The first, unedited receiver must not get a partial broadcast.
    let mut a = stock()?;
    let dir = PathBuf::from(env::var_os("THD75_SECTIONS").context("missing THD75_SECTIONS")?);
    let boot = env::var_os("THD75_BOOT").map(PathBuf::from);
    let mut images = crate::Images::load(&dir, boot.as_deref())?;
    for offset in [0x46760, 0x45ce0] {
        images
            .dsp
            .get_mut(offset..offset + 4)
            .context("builder")?
            .fill(0);
    }
    let mut b = Radio::with_dsp(images, DspMode::Reply)?;
    let snapshot = |radio: &Radio| -> Result<_> {
        Ok((
            radio.telemetry(),
            radio.frame_digest()?,
            radio.cpu.mem_read_as_vec(0xc3d4_1000, 4096)?,
            radio.cpu.mem_read_as_vec(0x8000_0c10, 61)?,
        ))
    };
    for radio in [&mut a, &mut b] {
        radio.tap(PanelKey::Function)?;
        radio.tap(PanelKey::Digit(5))?;
        assert!(radio.aprs_ready()?);
    }
    let before = [snapshot(&a)?, snapshot(&b)?];
    let aprs: AprsReport = "aprs:N0CALL:40100000:-76200000".parse()?;
    let err = aprs
        .receive_for(&mut [&mut a, &mut b])
        .err()
        .context("accepted bad APRS builder")?;
    assert!(format!("{err:#}").contains("0x80006760"), "{err:#}");
    assert_eq!([snapshot(&a)?, snapshot(&b)?], before);

    for radio in [&mut a, &mut b] {
        radio.reload()?;
        radio.tap(PanelKey::Mode)?;
        radio.set_signal(144_000_000, 128)?;
        assert!(matches!(radio.dstar_ready()?, [true, _]));
    }
    let before = [snapshot(&a)?, snapshot(&b)?];
    let dv = DstarReport::new('A', "N0CALL", "D75", "No partial call")?;
    let err = dv
        .receive_for(&mut [&mut a, &mut b])
        .err()
        .context("accepted bad DV builder")?;
    assert!(format!("{err:#}").contains("0x80005ce0"), "{err:#}");
    assert_eq!([snapshot(&a)?, snapshot(&b)?], before);
    Ok(())
}
