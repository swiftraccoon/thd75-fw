# Virtual stations and GPS routes

For these decoded reports select **DSP reply** in the [desktop app](README.md)
or pass `--reply` to the CLI. For live DSP detection use [station audio](DSP.md#listen-to-a-receive-test).
Everything here runs locally. All stations are synthetic. No microphone,
location permission, serial port, network or physical radio is involved.

In **Tools → Lab**, hover over **AMBE** for the
[startup status](DSP.md#run-the-dsp-in-a-radio-session). The simulated
reply sets the ready bit. The V1.03 updater alone leaves it clear.
The D-STAR examples below supply decoded reports.

## Receive an APRS position

1. At Home, press **F → 5** on the virtual keypad to enable APRS.
2. Open **Tools → Lab**. Leave the example coordinates and source
   **N0CALL**, or enter a different virtual source of one to six letters
   or digits. The GPS latitude and longitude fields also supply the
   station's coordinates. **Send fix** is optional and sets your own position.
3. Click **Receive position** and close Tools. On factory settings V1.03
   shows a **Fixed** station with the comment **Virtual station**.
4. Tap **5** to dismiss the popup, then **5** again to open the firmware's
   **Station List**. For a second station, dismiss the popup and repeat
   step 2 with a new source before opening the list.

Run the [same test](scenarios/aprs.txt) from `emulator/` in the CLI.

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" --reply --clock --replay scenarios/aprs.txt
```

## Move a station and receive digital reports

Press **F → 5** on a fresh guest. Open **Tools → Lab → More reports**,
choose **Moving**, enter a course and speed, then click **Receive report**.
Close Tools and dismiss the popup with **5**. Repeat with a different
position and the same source. The guest updates that station's record and
moves it to the front of its stored list. Other stations keep their own
rows. The list in Tools reads those rows directly. The LCD can apply
additional sorting and filters.

Try the [station scenario](scenarios/aprs-stations.txt) to check this
behavior with weather, an object and telemetry. The script ends on the
guest's Station List with **TEL**, **Ridge**, **N0CALL** and **WXTEST**.

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" --reply --clock \
  --replay scenarios/aprs-stations.txt aprs-history
```

All APRS source and recipient names use one to six uppercase letters
or digits without an SSID. Coordinates are signed millionths of a
degree. V1.03 chooses its own display units.

| Replay line | Input to the guest |
| --- | --- |
| `aprs:N0CALL:move:40100000:-76200000:90:12` | Course 90°, speed 12 knots |
| `aprs:WXTEST:weather:40100000:-76200000:73:270:12:16` | 73 °F, wind from 270° at 12 mph, gusts to 16 mph |
| `aprs:LAB:object:40100000:-76200000:Ridge` | Live object named Ridge, up to nine characters. The fixture uses day 01, 12:00 UTC |
| `aprs:TEL:telemetry:22:23:45:67:89:101:11001001` | Sequence 22, five 0–255 samples and eight bits. V1.03 shows the raw report |
| `expect:aprs-station:1:TEL` | Check the first stored station name |

## Read an APRS message

On a fresh guest, set **My Callsign** to **K1ABC** in menu **500**.
Return Home, press **F → 5**, then open **Tools → Lab → More reports →
Message**. Use **N0CALL** as the source and **K1ABC** as the recipient.
Leave the ID empty, click **Receive report** and close Tools. Tap **5**
to dismiss the popup, then **4** to open the firmware's Message List.
A second guest with its callsign unset can receive the same packet
without storing it as an incoming message.

The [message scenario](scenarios/aprs-messages.txt) shows a numbered
message and a separate incoming acknowledgment. In the test, the ACK
appeared as `ack15` and the original message stayed in row one. There
is no outgoing message in this exercise and no delivery confirmation.

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" --reply --clock \
  --replay scenarios/aprs-messages.txt aprs-history
```

| Replay line | Effect |
| --- | --- |
| `aprs:N0CALL:message:K1ABC::Hello friend` | Receive short text without requesting an acknowledgment |
| `aprs:N0CALL:message:K1ABC:15:Hello friend` | Receive a message with ID 15 |
| `aprs:N0CALL:ack:K1ABC:15` | Receive an independent acknowledgment for ID 15 |
| `expect:aprs-message:1:N0CALL:15:Hello friend` | Check sender, ID and text of incoming row one |
| `aprs-history` | Print the guest's stored station and incoming message lists |

Text accepts 1–67 printable ASCII characters, excluding `{`, `|` and
`~`. IDs accept 1–5 letters or digits. A numbered message can leave the
receiver busy as the guest clock advances. In tests the data band had
left receive state 6 after 100 ticks. The simulated DSP does not finish
an outgoing ACK exchange. Leave the ID blank for continued listening or
restart and press **F → 5** again. The stored message survives a reload.

The [APRS input](thd75-emu/src/reception/aprs.rs) puts a decoded AX.25
UI frame in the DSP receive ring, independent of carrier level. Group 3
command `0x91` arrives via IRQ 30. V1.03 copies the frame at `0xC0128EFC`
and selects the decoder at `0xC008BEF8`. The [history reader](thd75-emu/src/reception/aprs/history.rs)
follows the same slot indexes as the guest. Snapshot rewind and profile
storage apply to the guest records. No audio demodulation or radio
transmission takes place.

## Receive a D-STAR call

1. On a fresh guest, press **MODE** once at Home. Band A shows **DV**.
2. In **Tools → Lab**, select **A** to copy the current frequency.
   Keep **Off** for the tone, **Level 128** and **+20 ticks**. Click
   **Queue**, then **Advance** for 30 ticks.
3. Select **More reports → D-STAR**. Choose the ready band, enter a
   virtual source, optional suffix and short text. Click **Receive
   report** and close Tools. Look for the green **DIRECT** popup with
   the sender, **UR: CQCQCQ** and the message.
4. Press **Left** to dismiss the popup. Open **600 → View History** and
   press **Enter** to inspect the call. To try band B instead, start with
   **A/B → MODE** and select B in both Lab and the report form.

Run the [D-STAR scenario](scenarios/dstar.txt) to stop at the popup.
Append `tap:left select:600 enter` to finish on the RX History list.

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" --reply --replay scenarios/dstar.txt
```

The replay line `dstar:A:N0CALL:D75:Hello from the lab!` requires an open
virtual carrier on a DV band. Source and suffix accept uppercase letters
and digits, up to eight and four respectively. Leave both colons around
an empty suffix. Short text accepts 1–20 printable ASCII characters.

The [D-STAR fixture](thd75-emu/src/reception/dstar.rs) supplies the
decoded DIRECT header and short text in the band-specific DSP buffers.
Group 4 (A) or 5 (B) command `0xA0` starts the receive sequence. Command
`0xA4` with selectors 0 and 3 takes the firmware through `0xC0107692`
and `0xC0107B30`. Command `0xA2` ends the call and lets the firmware
write RX History. [Tests](thd75-emu/src/reception/tests.rs) check both
bands and a second call after dismissal. For decoded DV audio or short
text from recorded slow data, use the [offline voice monitor](DSP.md#monitor-decoded-d-star-voice).
Repeater routing and gateway service remain outside the model.

## Listen for a matching tone

1. On a fresh virtual radio, tap **8 TONE** twice at Home, then open
   **Tools → Lab**. Band A requests **CTCSS #8**.
2. Select **A** to use the current receiver frequency. Enter **Ridge**,
   choose **CTCSS**, set **Index 8**, and leave **Level 128** and
   **+20 ticks**. Click **Queue**, then **Advance** for 30 ticks.
3. Check **DSP** for **pass**. Change the index to **9**, then queue
   and advance again. The DSP row shows **blocked**. The meter still
   shows 128 because the carrier is present in both cases.
4. Close Tools, tap **8 TONE** again to select DCS, then repeat using
   **DCS** and **Index 0**.

The index is the raw code from V1.03's receive request. The DSP row
also shows the frequency or DCS code when the table contains it. Each station has
an exact frequency in Hz and a level from 0 through 255. A zero removes
the carrier. The [station model](thd75-emu/src/reception/station.rs)
compares the station type and index with the ARM's request. The
[simulated DSP](thd75-emu/src/peer.rs) reports changes through the
group 4 or 5 mailbox for A or B. In the tested receive state, command
`0x90` with payload `2` opens the tone gate and `0` closes it. Lab reads
the resulting state back from the guest. The carrier squelch remains a
separate observation. For a synthesized tone or a local WAV recording,
try the [offline detector](DSP.md#try-the-tone-gate). For timing with the loaded DSP,
try [a live tone](DSP.md#listen-to-a-receive-test).

## Play a route

In Lab, enter **Lat** and **Lon** in signed millionths of a degree. Use
positive values for north and east. Click **Queue fix** at +100 ticks,
change the position, queue another fix at +200 and **Queue loss** at
+300. Advance 100 ticks at a time and watch **Guest GPS**. Each point
sends four framed NMEA sentences on [UART1](thd75-emu/src/serial/gps.rs)
using the guest clock. The route changes position in discrete steps,
with speed and course fixed at zero.

The guest clock advances 100 ticks per modeled second. Delays count from
the current tick. Two points at the same deadline keep the last point.
Stations at different frequencies may change simultaneously. **Cancel
route** leaves the current fix and station schedule alone. **Cancel pending**
clears only future station changes. Rewind restores both queues. A restart
drops both queues and retains active stations in the same session.

Run the [combined scenario](scenarios/route.txt) for a route with a
changing tone. Replay files can contain recorded or hand-written fixes.

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" --reply --clock --replay scenarios/route.txt
```

| Replay line | Effect |
| --- | --- |
| `station:5:144000000:128:c8:Ridge` | Queue Ridge at +5 ticks. Use `off`, `c8` or `d0` for plain, CTCSS or DCS |
| `waypoint:50:40101000:-76200000` | Queue latitude 40.101°, longitude −76.2° |
| `waypoint:85:lost` | Queue a loss of fix |
| `cancel-route` | Drop future waypoints |
| `aprs:N0CALL:40100000:-76200000` | Deliver a position to an APRS-ready guest |
| `expect:tone:A:on` | Require a passing gate. Use `off` for blocked or `none` for inactive |
| `expect:gps:on` | Require a valid GPS fix |

Use the [paired comparison](README.md#compare-stock-and-edited-firmware)
to replay identical station and route changes on two guests. In Rust,
`Station::schedule_for` also queues a station on independently tuned
radios with separate clocks. Each receiver processes the same event at
its own relative deadline. `AprsReport::receive_for` and
`DstarReport::receive_for` deliver decoded reports immediately after
checking every selected receiver. The [two-radio D-STAR example](scenarios/dstar-receivers.txt)
uses `--receivers` to share a call. There is no radio-to-radio transmission.
