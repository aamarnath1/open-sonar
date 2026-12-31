# What SteelSeries GG does, and what open-sonar has

Checked on 2026-12-30, brought up to date on 2026-12-31, by reading an installed GG: its interface texts, its settings database and
its list of bindable actions. The gear is an Apex Pro TKL Wireless Gen 3 and an Arctis Nova 7 (22A1,
which GG treats as a Gen 2). The plan that follows from this is in `ROADMAP.md`.

**Have** = built. **Part** = some of it. **1.5** = planned for 1.5, with its phase. **Later** and
**No** = see the roadmap.

## Keyboard

| GG feature | open-sonar | Notes |
|---|---|---|
| Color per key, brightness | Have | |
| Actuation per key | Have | 0.1 to 4.0 mm |
| Five configurations per keyboard, duplicate, rename | Have | As many as you want, on the PC |
| Switch configuration when an app starts | Have | |
| Game presets for actuation | Have | |
| OLED: own picture, animation | Have | 128 x 40, one color |
| OLED: system monitor, Discord, game stats | Part | PC load, clock, music, battery, pets. Discord and game stats: later |
| Key bindings: another key, media, launch an app, Windows shortcuts, off | 1.5, phase 4 | |
| Macros: recorded keys with delays, text macros, repeat modes | 1.5, phase 4 | |
| Meta layer (SS key + key) | Later | Lives in the keyboard |
| Rapid trigger and its sensitivity | Part | Written, not yet tried on a keyboard |
| Rapid tap (SOCD), up to 5 pairs | 1.5, phase 5 | GG itself warns that Counter-Strike 2 bans it |
| Protection mode | 1.5, phase 5 | |
| Second actuation point with its own binding, up to 8 keys | Later | Needs bindings in the keyboard |
| Lighting effects (color shift, wave, breathe, rainbow, ripple), reactive layer, idle effect | 1.5, phase 6 | |
| Audio visualizer, screen colors, lighting per game event | Later | |
| Sleep timer, low power mode, battery light, lock key color | 1.5, phase 5 | For the 2.4 GHz and Bluetooth side |
| Saving to the keyboard, for use without the PC | Later | Writes flash memory; see the roadmap |
| Layout region, firmware update, recovery | No | |

## Headset (Nova 7)

| GG feature | open-sonar | Notes |
|---|---|---|
| Battery, ChatMix dial, mute, on/off | Have | |
| Sidetone, mic volume, mic light, volume limiter, auto-off | Have | Changes need GG closed |
| Equalizer stored in the headset, 2.4 GHz | 1.5, phase 3 | 10 parametric bands (command A7), byte layout unknown. The PC equalizer exists already |
| Separate equalizer for Bluetooth, or both kept the same | 1.5, phase 3 | The only equalizer that works on a phone |
| Equalizer for the microphone, stored in the headset | 1.5, phase 3 | |
| Bluetooth on when the headset starts | Works on 22A1, also after a restart without the dongle | Changes need GG closed |
| Game sound during a Bluetooth call: leave, lower or mute | Leave and mute work on 22A1; lower not tried | Changes need GG closed |
| Firmware versions | 1.5, phase 3 | Read only |
| Factory reset | No | |

## Sound (Sonar)

| GG feature | open-sonar | Notes |
|---|---|---|
| Channels, app routing, master | Have | |
| Parametric equalizer, bass, treble, voice, presets | Have | |
| Mic: noise reduction, gate, compressor, impact noise | Have | |
| Smart volume, noise cancelling on Chat | Have | |
| Hear yourself, mic test | Have | |
| Fallback when a device disappears | Have | |
| Hotkeys: mic mute, volumes, output | Part | Missing: ChatMix, master, one device per channel. Phase 4 |
| Virtual surround | Have | Width, distance and a speaker map. 7.1 needs Steam Streaming Speakers set to 7.1; no version for speakers |
| Echo cancelling | Later | |
| Import, export and share sound profiles | Have | As a short code |
| Test sounds per type | Later | |
| Streamer mode (second mix) | No | |

## Everything else

| GG feature | open-sonar |
|---|---|
| One profile across all devices, linked to a game (QuickSet) | Part: the keyboard. Sound per game is planned |
| Mice: DPI, polling rate, buttons, lights | Community: help wanted |
| Moments (clips), 3D Aim Trainer, Aim Tools, giveaways, accounts, cloud sync | No |
