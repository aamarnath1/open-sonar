<img src="assets/logo.svg" width="96" alt="">

# open-sonar

A small Windows audio mixer. It sorts your apps into channels (Game, Chat, Media, Aux, plus Mic) and
gives each channel its own volume, mute, output device and EQ. It is an open-source, lightweight
stand-in for SteelSeries Sonar: no driver, no account, one 3 MB exe in the tray.

**Status:** early. It works day to day, but it was tried on only one PC, with an Arctis Nova 7 Gen 2 and an Apex
Pro TKL Wireless Gen 3. Open work is in [ROADMAP.md](ROADMAP.md) and the issues.

**Have another SteelSeries device?** Your report helps a lot, and needs no code:
[CONTRIBUTING.md](CONTRIBUTING.md).

## What it does

- **Channels:** drag an app onto a channel. The channel sets the app's volume and output device.
- **Fallback device:** if a device disappears (TV off, dongle unplugged), sound moves to another one
  and moves back when it returns.
- **EQ per channel:** drag a curve, search presets, share them as a code. A few ready-made ones, or your own Sonar profiles, which you can copy and edit. Adds about 40-50 ms.
- **Mic processing:** noise cancelling, gate, EQ and level control.
- **Setups:** save every channel's device as "Desk" or "TV" and switch with one click.
- **Extras:** spatial audio, volume boost, global hotkeys, lower Media while someone talks, light and dark.
- **Arctis Nova 7:** battery, ChatMix dial and headset settings (read-only while GG is running).
- **Apex keyboards:** a pet on the screen that types along, lights for the shortcuts of the app in front, key colors, and actuation per key on Apex Pro TKL and Mini boards (quit GG first).
  Confirmed on the Apex Pro TKL Wireless Gen 3 only: see [docs/GEAR.md](docs/GEAR.md).

## Requirements

| For | You need |
| --- | --- |
| The mixer | Windows 11. Windows 10 (2004 or newer) is meant to work but not tried yet: [tell us](https://github.com/aamarnath1/open-sonar/issues/new/choose) |
| EQ and virtual 7.1 | Steam installed (it provides the "Steam Streaming Speakers" device) |
| Mic processing | [VB-Cable](https://vb-audio.com/Cable/) |
| Building | [Rust](https://rustup.rs), toolchain `stable-x86_64-pc-windows-gnu` |

## Install

1. Download **open-sonar-setup** from the [latest release](https://github.com/aamarnath1/open-sonar/releases/latest)
   and run it. No admin rights needed.
2. Windows may say **"Windows protected your PC"**, because the installer is not signed. Click **More info**, then
   **Run anyway**. Every installer is built from this source on GitHub, not on someone's PC.

To update, run the newer installer; your settings stay. To remove it: Windows Settings › Apps › open-sonar. Every
app then goes back to the device it had before.

**Mac:** planned, see [ROADMAP.md](ROADMAP.md).

### From source

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

This builds the app, installs it to `%LOCALAPPDATA%\Programs\open-sonar`, sets it to start with
Windows and starts it. Run it again to update; your settings stay. To remove it, run
`scripts\uninstall.ps1` the same way.

## First steps

1. Left-click the tray icon to open the mixer (http://127.0.0.1:47800).
2. open-sonar starts **paused** and changes nothing. Click **Paused** at the top to turn it on.
3. Click a channel to choose where it plays and how it sounds. Drag your apps onto the channels.

**Reset routing** puts every app back where it was. Full guide: [docs/USER-GUIDE.md](docs/USER-GUIDE.md).

## Beta: tell us how it goes

Start menu › **open-sonar - report a problem** (or Settings › **Make a report**) collects your system specs, what Windows and
open-sonar see of your SteelSeries devices, and errors. You read it all first; then send it with GitHub, or without an account, or save it as a file
and send that. It works also when open-sonar does not start. Your name, serial numbers and the names of your other programs
are left out.

## Using it next to SteelSeries GG

Both can run at once, but Sonar is a second mixer. Put open-sonar's channels on real devices, not on
the "SteelSeries Sonar" ones, or turn Sonar off in GG. To drop GG completely, follow
[docs/EXIT-GG.md](docs/EXIT-GG.md).

## Something wrong?

Click **Check everything** under Settings, or run:

```powershell
& "$env:LOCALAPPDATA\Programs\open-sonar\open-sonar-cli.exe" doctor
```

If an app is silent and open-sonar is not running, run the same command with `restore-pins`.

| File | Where |
| --- | --- |
| Settings | `%APPDATA%\open-sonar\config.json` |
| Log | `%LOCALAPPDATA%\open-sonar\open-sonar.log` |

## Development

```powershell
cargo build --release
cargo test
```

`cargo test` needs no audio devices.

- `src/engine.rs` applies the settings to Windows; `src/pipe.rs` runs the EQ and mic audio.
- `src/gear.rs` recognizes SteelSeries devices and drives keyboards; `src/hid.rs` is the USB layer.
- `src/server.rs` is the HTTP API ([docs/API.md](docs/API.md)); `ui/index.html` is the whole mixer page.
- [docs/DESIGN.md](docs/DESIGN.md) says how it works and why.

If the mixer crashes, a watchdog process restarts it, so stop it with **Quit** in the tray. Set
`OPEN_SONAR_NO_WATCHDOG=1` to run without the watchdog.

## License

[MIT](LICENSE). Borrowed facts and tables are credited in [THIRD-PARTY.md](THIRD-PARTY.md). open-sonar is not made,
approved or supported by SteelSeries. It changes settings on your devices at your own risk.
