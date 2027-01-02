# How open-sonar works, and why

One Rust exe with a tray icon, a small web server on `127.0.0.1:47800` and one HTML page. No driver, no
service, no admin rights. Idle it uses about 20 MB of memory.

## Routing

Windows can remember an output and input device per app (Settings > Sound > Volume mixer). open-sonar sets
that through `IAudioPolicyConfigFactory`, an interface Windows does not document; its id changed once, in
21H2 (`src/policy.rs`). Volume and mute are the app's own audio session.

- An app that is already playing may stay on its old device until it opens a new stream.
- Before the first change to an app, its old device is kept in `original_pins`. **Reset routing** puts it back.
- It starts read-only. SteelSeries Sonar uses the same Windows setting, so two mixers would fight over it.

## Fast without asking all the time

- Windows tells when devices, defaults or an app's sound change (`audio::Cache`), when another app comes to the front
  and when captured sound is ready; the headset tells when its dial moves. The regular pass every 5 s is only for
  what nobody tells. A pass that finds nothing changed costs about a millisecond, so a slider reaches Windows in about 3 ms.
- Settings are written half a second after the last change, in the background, and before exiting.
- The page has one live connection for changes and level meters.
- `vendor/easyfft` stands in for a general FFT library that made up a third of the exe. Its output for the noise
  cancelling differs from the original by less than -130 dB.

## EQ without a driver

Muting an app also silences what can be captured from it, so apps on the EQ play into a device nobody hears
(Steam Streaming Speakers). `src/pipe.rs` captures each app from there, runs the EQ (`dsp/src/lib.rs`) and plays it
on the channel's real device. This adds 40-50 ms. A sound starts with 20 ms in hand and everything ready goes to the
device at once, so a busy PC does not make it crackle; `eq.gaps` in the state counts gaps that could be heard.

A channel can play on two devices at once. One pipe then feeds both, each with its own queue, clock correction, volume and
delay (`pipe::Queue`). Other threads open and close devices, so one that fails or goes away does not hold up the other. Master is
left out of the app's Windows volume there and applied per device after the limiter, since only one of them can be the one
whose Windows volume is Master. `open-sonar-cli two-outputs <name> <name> [minutes]` counts gaps on two devices.

Some games use Windows' spatial audio (`ISpatialAudioClient`), and an app's volume does nothing to that. They are
recognized by it: they can be heard while their session's meter stays at zero. Their volume is applied in the pipe, so it
needs the presets (EQ) on.

If open-sonar stopped, those apps would be silent. So quitting and shutting down move them back first, and a
watchdog restarts the program after a crash.

An output that has been silent for a minute is stopped, and started again with the next sound: while one plays, even
silence, Windows does not let the PC sleep.

The sound processing is a crate of its own (`dsp/`), built for speed; the rest is built for size.

The mic needs a virtual microphone for other apps to pick: VB-Cable.

## SteelSeries devices

`src/hid.rs` is the USB layer, `src/gear.rs` keyboards and recognition, `src/headset.rs` the headset,
`src/screen.rs` the keyboard's screen. The commands are in [GEAR.md](GEAR.md). `src/bench.rs` has the hands-on tests
(`open-sonar-cli test`, [HANDS-ON.md](HANDS-ON.md)) and `src/headset_eq.rs` the EQ stored in the headset, which only they use so far.

- Settings live in open-sonar's own config and are sent again when a device comes back. It writes no profiles
  into a device's own memory.
- While SteelSeries GG runs, open-sonar changes nothing on keyboards: GG repaints them all the time.
- "Accepted" from a device proves little: some accept a wrong command and ignore it. Look, feel, or read the
  value back.

## Keys that do something else

`src/remap.rs`. A low-level keyboard hook on a thread of its own compares the place of each key (scan code) with a
table and answers "pass" or "swallow"; another thread sends the new keys, marked so that the hook ignores them. There is
no hook while no key is changed.

- What a press sent down is what its release lets go, also when the profile changed in between. Pausing and quitting
  let go at once; after a crash the watchdog does.
- Windows drops a hook that answers late, without a word. So it is put in again every 5 s, which also covers sleep.
- While an administrator's window, a password screen or the tray menu is in front, the hook hears nothing. Held keys
  are let go before and after.
- Combinations are ordinary Windows hotkeys (`src/hotkeys.rs`) and need no hook.

## Page

`ui/index.html` is built into the exe. Controls are made once and updated in place, never while someone is using
them. Clients use the same HTTP API as the page ([API.md](API.md)).

## Building

The toolchain is `stable-x86_64-pc-windows-gnu`, which needs no Visual Studio. The `windows` crate stays at 0.58
because newer versions need extra tools there.
