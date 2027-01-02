# open-sonar roadmap

open-sonar is a standalone Windows audio mixer that replaces SteelSeries GG Sonar for the
Arctis Nova 7, and runs Apex keyboards. How it works: `docs/DESIGN.md`. Clients use only the HTTP API in
`docs/API.md`; breaking changes to it are noted there.

What comes next, with what each feature must do before it counts as done: [docs/PLAN.md](docs/PLAN.md).

## What people want

SteelSeries has no public list of requests: feedback goes through a button inside GG. So this list was put together
on 2026-12-31 from articles, reviews and other projects' issue pages. Forums could not be read, so the order is a
guess. **Missing yours? [Open an issue](https://github.com/aamarnath1/open-sonar/issues/new/choose) and it goes on the list.**

| People ask for | Here |
|---|---|
| No account, no ads, no telemetry | Have |
| Sound that does not vanish when the virtual devices break | Have: apps go to the real device; only the EQ uses a silent one |
| A second choice when a device is gone, and back again | Have: one per channel. An order of several: planned |
| Each channel on its own device | Have |
| Low CPU and memory | Have, and measured again before each release |
| Settings that stay after an update | Have |
| An exact battery level, on screen too | Have |
| Control from a Stream Deck or by hotkey | Part: hotkeys and an HTTP API. A Stream Deck plugin: planned |
| Changing the sound per game by itself | Have |
| A richer keyboard screen | Have |
| On-screen colors that match the keys | Planned: a color calibration |
| A macro recorder that works | Planned, phase 4 |
| A better mic over Bluetooth | Not possible in software: Bluetooth itself lowers the quality. open-sonar warns about it |
| Linux | Not planned here; see [Linux-Arctis-Manager](https://github.com/elegos/Linux-Arctis-Manager) |

## Sound on every setup

Tried so far on one PC with a USB headset, monitors and a TV.

- [x] Any output Windows shows can be chosen: headset, DAC, monitor, TV, Bluetooth.
- [x] Each output says what it is: plug, bits, rate. `doctor` and the report have it too.
- [x] Warnings: spatial sound turned on twice (Dolby, DTS or Windows Sonic), Bluetooth in call quality.
- [x] An app that plays on two devices at once (Discord with its own output choice) is not heard twice.
- [ ] Tried with a DAC at 96 and 192 kHz, a GameDAC, Voicemeeter, Wave Link, a Bluetooth headset.
- [ ] Say so when an app cannot go through the EQ: exclusive mode, ASIO, protected calls.
- [ ] HDMI: do not cut the first moment of a sound.
- [ ] Find a device again after a driver update gave it a new id.
- [ ] Several outputs in order of preference.
- [x] Two outputs at once for a channel (headset and TV), each with its own volume, mute and delay.

## Spatial audio

- [x] Focus to immersive, close to far, five ready-made places, and a map with speakers to drag.
- [x] 7.1 from games that send it.
- [x] Closer to real hearing, checked against a model of a head: bass is nearly equal in both ears, treble is not, voices
      keep their sound, and with 7.1 what is behind you sounds a little duller than what is in front.
- [ ] Measured heads (HRTF). The [SADIE II](https://www.york.ac.uk/sadie-project/database.html) set has a license that fits.
- [ ] A version for speakers; it is for headphones today.
- [x] A test sound that walks around you, with a dot on the map.
- [x] A left/right balance, and mono for one ear.
- [x] Night mode: quiet sounds up, loud ones down.
- [ ] Headphone corrections from AutoEq.

## More devices

One at a time, each marked untried until someone who owns it reports that it works. First only reading, then
settings the device forgets when unplugged. Facts come from documented projects; code only from those with a
license that fits.

1. Other Nova 7 models (Gen 1, 7X, 7P): battery, ChatMix, sidetone.
2. Nova Pro Wireless: battery, ChatMix, base station screen ([BaseDeck](https://github.com/OverbuiltWorks/BaseDeck)).
3. Nova 5, 5X and 3.
4. Apex Pro TKL Gen 3 with a cable ([apex-control](https://github.com/Rikearon/apex-control)).
5. Mice: DPI, polling rate, lights ([rivalcfg](https://github.com/flozz/rivalcfg)).
6. QcK Prism mouse pads, Alias microphones, Arena speakers: lights, then what is special about each.

## 1.5: gear

Everything GG's device side does that is worth having, one phase at a time. The full comparison is
in `docs/GG-AUDIT.md`. A phase is done when its gate passes on the real keyboard or headset, not
when the code is written: the keyboard answers "accepted" to wrong commands too.

Done so far:
- [x] Recognize SteelSeries gear; My gear page and tray item.
- [x] Color and actuation per key, in a rail on the left of the keyboard.
- [x] 20 color themes, your own themes, and actuation presets for 10 kinds of games, with undo.

### Phase 1: profiles
Gate passed on the Apex Pro TKL Wireless Gen 3. Still to try: importing from GG.
- [x] Named gear profiles that hold color and actuation: add, copy, rename, delete, switch.
- [x] Link a profile to apps: it switches when the app is in front and back afterwards.
- [x] The keyboard's own shortcuts: next profile (C1-C5) and brightness, both ways.
- [x] Import the keyboard configurations GG has stored.
- **Gate:** two profiles with different WASD depth; starting a linked app changes the feel within 2 s.
- Stored in open-sonar's own settings, not in the keyboard. First, because every later phase adds
  its settings to a profile.

### Phase 2: the keyboard's screen
- [x] Test on the wireless TKL: send a picture, give the screen back (commands `0A` and `0B`).
- [x] Show a picture or GIF, with a preview on the page (128 x 40, black and white).
- [x] Show live information: clock, volume and channel, headset battery, active profile.
- [x] More of it: date, what is playing, PC load, keyboard battery, own text; pages, fonts, black on
      white; dark while away.
- [x] Ready-made animations, community GIFs, sound bars, ChatMix dial, mic state.
- [ ] Ideas for later: timer, caps lock.
- **Gate:** a picture is upright and stays; closing open-sonar gives the screen back.

### Phase 3: headset, 2.4 GHz and Bluetooth
- [ ] Check every command against the headset by reading the value back.
- [x] Bluetooth on at start; what game sound does during a Bluetooth call.
- [ ] Equalizer in the headset: 2.4 GHz, Bluetooth and mic, or one for both links. Copy one from a
      sound profile. Extends.
- [ ] A warning when the headset's equalizer and the PC's both run (they add up).
- [x] Keyboard through its 2.4 GHz receiver: color and actuation.
- **Gate:** the Bluetooth equalizer can be heard on a phone with the PC off.

### Device reports: help from people with other gear
Only two devices were tried here (Arctis Nova 7 Gen 2, Apex Pro TKL Wireless Gen 3), each on one firmware.
- [ ] **Help improve** in My gear: makes a short text report. Model, USB ids, firmware, interfaces with their
      report sizes, which known read commands answer, the last errors. Shown in full before it is shared.
- [ ] Guided check, a minute long: "did the keys turn orange?", "press SteelSeries key + F9". Only for commands
      known for that family; everything is put back.
- [ ] **Copy for an AI chat**: the same report with an introduction, so an AI assistant can help the user.
- [x] A form for device reports on GitHub, filled in by hand with the result of `open-sonar-cli gear`.
- [x] **Send**: opens GitHub's form filled in. No server and nothing sent by itself.
- [x] A way to send it without a GitHub account.
- [ ] A web page with the same report for people without open-sonar (WebHID: Chrome and Edge only).
- [ ] Known devices list with model, firmware and what was confirmed, made from the reports.
- Never in a report: serial numbers, user name, app names, typed keys. Never sent to a device: commands not
  known for its family, or a sweep to see what answers. Some commands erase or flash.
- **Gate:** a report from a device that is not ours is enough to add its row to `BOARDS`.

### Mac
- [ ] My gear on a Mac: colors, actuation, screen, headset settings. The USB layer (`src/hid.rs`) needs a Mac
      version, and the audio modules stay out of that build.
- [ ] A download for it, built on GitHub.
- [ ] Mixer: looked at after that. Windows and macOS route sound in completely different ways.
- **Gate:** tried by hand on a real MacBook with a keyboard and a headset.

### Phase 4: bindings, shortcuts and macros
- [ ] Built for 0.10, to be tried by hand: bind a key or combination to: another key, media, launch an app, a Windows shortcut, a
      profile, any open-sonar action, or nothing.
- [ ] More open-sonar actions: ChatMix, master volume and mute, next preset (built for 0.10); output per channel.
- [ ] Macros: record, edit delays, text; play once, a number of times, while held, or on/off.
- **Gate:** each kind works in a normal app and in a full-screen game; quitting open-sonar puts
  every key back.
- Runs in Windows, so it works with any keyboard but only while open-sonar runs. Some anti-cheat
  systems object to macros, so they are off until turned on and can be limited to chosen apps.

### Phase 5: key feel and power
- [ ] Rapid trigger with sensitivity: written for the Apex Pro TKL Wireless Gen 3, not yet tried on one.
- [ ] Rapid tap pairs, protection mode.
- [ ] Sleep timer, low power mode, battery light, lock key color.
- **Gate:** a key-down test like the one that proved actuation, for each setting.

### Phase 6: lighting effects
- [ ] Wave, breathe, color shift, rainbow; reactive and idle layers. Mice and mouse pads move along.
- **Gate:** smooth, and under 1% CPU.

### Release
- [ ] Every gate passed again on one build, over the cable and the receiver.
- [ ] User guide and gear table updated; version set to 1.5.0; tagged.

## 2.0: ideas

From a look at what other apps do and what their users ask for (2026-12-30).

Sound:
- [x] Drag the EQ curve instead of ten sliders, with plain names (rumble, warmth, voices, footsteps, sparkle).
- [ ] Hold to hear the original, at the same loudness.
- [x] A preset per game, whether or not it is in front.
- [ ] A light when a sound is turned down to avoid clipping.
- [ ] Import headphone corrections in AutoEq's text format.
- [ ] Record and replay five seconds of the mic, before and after.

Keyboard:
- [x] Hold Ctrl, Alt or Win: only the keys with a shortcut in this app light up.
- [x] A pet on the screen that reacts to typing, and typing speed.
- [x] Share a theme or a sound as a short code. No server; shown before it is used.
- [ ] Ripples when typing, and lights that follow music.
- [ ] Health, ammo and bomb timer in CS2 through Valve's own game state feed.
- Listening to keys must stay on the PC, count nothing but totals, and be off until turned on. No macros that play
  for the user, and nothing that reads or changes a game: anti-cheat systems object to both.

Later: Discord on the keyboard's screen, Snake or other small games there.

## Not in 1.5

Writing profiles into the keyboard for use without the PC. Apex keyboards with onboard profiles keep five,
the Nova 7 one set of settings, mice one. It erases and rewrites flash memory. For the wireless 2022 and
later boards no working write is published anywhere, and a whole-profile write once left an older Apex Pro sending
random keys. Steps, each only when the one before is proven:
1. Read all five profiles over the cable, twice, with equal results. Only the read command is allowed in the code.
2. Keep them as a backup file, and see that one change made in GG changes only the expected bytes.
3. Write a profile's own unchanged bytes back to one the owner can lose, and compare.
4. Only then "Save to keyboard": one click, never by itself, and nothing when the data is the same.

Firmware updates are not planned: on some boards they use the same commands as profiles, and a mistake can break the
device for good.

## Next

- [x] Log file: `%LOCALAPPDATA%\open-sonar\open-sonar.log`.
- [x] Lock poisoning and engine retry, so one panic cannot stop the app.
- [x] Unit tests for config, routing decisions, ChatMix and the API.
- [ ] Move channels off Sonar's virtual devices, and clean up pins that point at them.
- [x] Device hot-plug: fallback device when the TV turns off or the dongle is unplugged.
- [x] Event stream (SSE) so clients do not have to poll.
- [ ] EQ pipe clock drift (no clicks over long sessions).
- [x] Crash recovery (watchdog), install script, CI.
- [x] Sound profile per output device (Media on the TV, the rest on the headset).
- [x] Global hotkeys: mic mute, Game/Media volume, output cycle.
- [x] Tray notifications: battery low, headset on/off, device missing/back.
- [x] Media ducking while someone talks in Chat.
- [x] Mic monitor (hear the processed mic).
- [ ] Headset onboard EQ written from a profile: written, but untested, and the Nova 7 Gen 2 seems to use another format.
- [x] Virtual 7.1 for Game through Steam Streaming Speakers set to 7.1.

## Later

- Virtual surround: VB-Cable "CABLE In 16ch" set to 7.1 as the Game sink, plus an HRTF downmix.
- [x] Impact-noise reduction; echo cancelling still open.
- [x] Level meters in the API, for clients (`GET /api/v1/levels`).

## Not planned

Streamer mode, Sonar 3D, cloud account, telemetry, auto-updater, game library scanning,
firmware updates, clips, aim training.
