# SteelSeries gear

How open-sonar finds SteelSeries devices, what it can set on each, and how to add one.

## What works

| Device | Recognized | Controls | State |
| --- | --- | --- | --- |
| Arctis Nova 7 family | yes | battery, ChatMix, sidetone, mic, EQ (Headset panel) | used on 22a1 |
| Apex Pro TKL Wireless Gen 3 (1646 cable, 1644 receiver) | yes | colors, actuation | both work on its cable and through the receiver |
| Apex Pro TKL Wireless 2023 (1632, 1630), Apex Pro Mini Wireless (1626, 1624) | yes | colors, actuation | untried |
| Apex Pro TKL 2023 (1628), Apex Pro TKL Gen 3 (1642) | yes | colors, actuation | untried |
| Other wired TKL and Mini boards (161e, 1620, 1634, 1648, 1660, 1662) | yes | colors | untried |
| Apex 5, 7, Pro and other first-family boards (1610, 1612, 1614, 1618, 161c, 1640, 1650, 1652) | yes | colors | untried |
| Other headsets | yes | none yet | |
| Mice | yes | none yet | help wanted |

"Recognized" means it is listed with its name. That needs no table, so new models show up too.
`open-sonar gear` prints the list (it only reads).

## How devices connect

Every SteelSeries device has USB vendor id 1038. Settings go through a vendor HID interface with usage
page FFC0: short commands as output reports (64 bytes), long tables as feature reports. The device
answers with an input report: the command byte, then 00 when it accepts or an error code.

Wireless keyboards have two product ids, one for the cable and one for the 2.4 GHz receiver. Commands
through the receiver have bit 40 set (21 becomes 61). An error or no answer there means the keyboard is
off, asleep, or on its cable. open-sonar uses the cable when both are present.

SteelSeries GG repaints the lighting all the time, so open-sonar changes nothing while GG runs. After
GG quits it sends your stored settings, and again whenever the keyboard comes back. Until then (some
seconds after a wireless keyboard is turned on) the keyboard shows its own lighting.

## Profiles

A keyboard's settings are kept in named profiles in open-sonar's own config, never in the keyboard. A
profile can leave its colors or its actuation unset. Switching to one like that sends the "back to stored
lighting" command, or the actuation GG has stored for the keyboard (1.8 mm for every key if there is
none), so nothing of the previous profile stays. If no profile of a keyboard sets anything, nothing is sent.

Five times a second open-sonar checks which app is in front, if any profile is linked to an app. Store apps run
inside `applicationframehost.exe`, so they cannot be linked one by one.

Importing reads GG's `apps\engine\db\database.db`, table `configurations`, read-only.

## Keyboard commands (hex)

| | First family | Wired TKL / Mini | Wireless, on cable |
| --- | --- | --- | --- |
| Colors, `n` then `key r g b` each | `3A` | `40` | `21` |
| Back to stored lighting | `3B` | `41` | `22` |
| Actuation, `n 00` (wireless `00 n`) then `key press reset` each | `31 47` per other projects, untried here | `38 61` | `2F` |
| Battery | | | `92` |
| Rapid trigger distance, then on or off (**untried**) | | | `37`, `36` |
| Picture on the screen, 640 bytes | `61` | `1F 81` | `0A` |
| Give the screen back | `69` | `1F 82` | `0B` |
| Load the keyboard's own profile `n` (0-4 = C1-C5) | | | `13 n` |
| Brightness 0-10, `level 01` (01 = set it) | | | `20` |
| Read the lighting settings; the first byte is the brightness | | | `A0` |

- Screen pictures are 128 x 40, one bit per pixel. The 2024 models take columns of 8 pixels (byte
  `x + 128 * (y / 8)`, top pixel in bit 0), older ones rows (left pixel in bit 7). Seen to work on 1644 only.
  The keyboard keeps showing a picture without being sent it again, and does not store it.
- Keys are USB key codes. F0 is the SteelSeries key, FB is play/pause.
- Actuation frames must hold all 68 adjustable keys. Press and reset are raw sensor values; each
  model has its own millimeter table in `src/gear.rs`.
- **Layer order:** `00` is the layer (first actuation point). Wired boards take `count, layer`; wireless
  ones take `layer, count`. The keyboard answers 00 to the wrong order too and ignores the frame, so
  that answer proves nothing. Checked on 1646 by giving Right Ctrl press 0, reset 0: with
  `layer, count` Windows saw the key go down untouched 9 times out of 9, with the other order never.
- **One at a time.** A command sent while the keyboard still takes another is lost: no answer to it, only a
  stray `40 0A` (seen on 1644 when colors met a moving screen). So open-sonar takes turns, waits for each
  answer, and tries up to three times.
- **Shortcuts** (seen on 1644): the interface with usage page FFC1 reports `13 n` when SteelSeries key + F9
  loads profile `n`, and `20 level` for F11 and F12. These have no receiver bit. Commands from the PC
  are not reported there.
- Loading a profile puts its own actuation back, so everything is sent again after it. open-sonar loads one
  only when the user picks another profile, and once at its start, not when an app comes to the front.
- The level dims the colors open-sonar sends as well, so on wireless models those are sent at full brightness.
- Unknown: whether these actuation values survive unplugging. open-sonar sends them again anyway.
- Rapid trigger is offered for 1644 and 1646 only and marked untested. Nothing is sent for it unless it was turned on
  once. Rapid tap and the second actuation point are not touched.

## Headset EQ (Nova 7 Gen 2)

**Tried on a 22a1:** reading fits (2026-12-31: ten bands each, all flat, named "Flat"). Written values read back the same, and a strong
curve for 2.4 GHz was heard (2027-01-01). A preset for Bluetooth was heard from a phone the same day. The headset is described as having three EQs of its own, numbered 0 = 2.4 GHz,
1 = Bluetooth, 2 = mic. Only `src/headset_eq.rs` uses this, only for 22a1, 227e, 229e, 22a5, 22a9 and 22ad (the ids
both sources list and open-sonar knows), and only when someone writes an EQ on the page or runs a hands-on test ([HANDS-ON.md](HANDS-ON.md)).

| Command | | Answer |
| --- | --- | --- |
| `A6 slot` | read the preset's name | `A6 slot type name` |
| `32 slot` | read its ten bands | `32 slot`, then 10 x 6 bytes |
| `A7 slot type name` | write the name; type 0 = one of the headset's presets, 1 = custom | |
| `33 slot`, then 10 x 6 bytes | write the bands | |
| `27` | use what was written | |

One band is 6 bytes: frequency in Hz (2 bytes, low byte first), filter (1 peak, 4 low shelf, 5 high shelf), gain in
tenths of a dB (signed, at most 12 dB), and Q x 1000 (2 bytes, low byte first).

- **How sure this is:** a Nova 7P Gen 2 (2298) answered both questions this way, kept a custom curve written this way
  and its owner heard it ([Arctis-Sound-Manager issue 146](https://github.com/loteran/Arctis-Sound-Manager/issues/146)).
  The same family is said to use the same format.
- **The sources disagree once:** Linux-Arctis-Manager sends the frequency high byte first. The answers of the real headset
  have the low byte first, so that is used here.
- 2258 is left out: one source calls it Gen 2, the other the older model.
- Whether the curve survives turning the headset off without `09` (save to flash) is not known, so the page sends `09` after it. The
  hands-on tests do not.
- The other models get the older format, `33` and ten single bytes. On a Gen 2 headset its first
  gain would be read as a slot that does not exist.

## Adding or confirming a device

1. Run `open-sonar gear` and note the name and ids.
2. A keyboard of a known family needs one row in `BOARDS` in `src/gear.rs`: product id, family, size
   and feature report length. The length is checked before anything is sent.
3. Quit GG and run `cargo test hardware -- --ignored --nocapture`. It turns every key orange and
   resends the actuation GG has stored.
4. Set a few key colors and one key's actuation in the mixer. If they do what they say, add the id to
   `TESTED` and update the table above.

Do not send commands you have not seen documented or captured: some opcodes erase or flash firmware.

## Sources

The headset EQ format comes from [Linux-Arctis-Manager](https://github.com/elegos/Linux-Arctis-Manager) and
[Arctis-Sound-Manager](https://github.com/loteran/Arctis-Sound-Manager). Both are GPL: only the facts were taken, no code.

The rapid trigger commands come from [steelmc](https://github.com/milescoviello/steelmc) (MIT), which does not claim to
have tried them on this keyboard. Its values for colors, actuation and battery are the same as the ones that work here.

Protocol facts and the actuation tables come from
[steelseriesgg-rs](https://github.com/Ven0m0/steelseriesgg-rs) and
[OpenGG](https://github.com/Lampadina17/OpenGG), both MIT, Copyright (c) 2024 ScepticDope. They were
checked against an Apex Pro TKL Wireless Gen 3 where the table says so.
