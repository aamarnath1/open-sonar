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

## EQ without a driver

Muting an app also silences what can be captured from it, so apps on the EQ play into a device nobody hears
(Steam Streaming Speakers). `src/pipe.rs` captures each app from there, runs the EQ (`src/dsp.rs`) and plays it
on the channel's real device. This adds 40-50 ms.

If open-sonar stopped, those apps would be silent. So quitting and shutting down move them back first, and a
watchdog restarts the program after a crash.

The mic needs a virtual microphone for other apps to pick: VB-Cable.

## SteelSeries devices

`src/hid.rs` is the USB layer, `src/gear.rs` keyboards and recognition, `src/headset.rs` the headset,
`src/screen.rs` the keyboard's screen. The commands are in [GEAR.md](GEAR.md).

- Settings live in open-sonar's own config and are sent again when a device comes back. It writes no profiles
  into a device's own memory.
- While SteelSeries GG runs, open-sonar changes nothing on keyboards: GG repaints them all the time.
- "Accepted" from a device proves little: some accept a wrong command and ignore it. Look, feel, or read the
  value back.

## Page

`ui/index.html` is built into the exe. Controls are made once and updated in place, never while someone is using
them. Clients use the same HTTP API as the page ([API.md](API.md)).

## Building

The toolchain is `stable-x86_64-pc-windows-gnu`, which needs no Visual Studio. The `windows` crate stays at 0.58
because newer versions need extra tools there.
