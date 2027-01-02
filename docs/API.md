# open-sonar HTTP API

Base URL: `http://127.0.0.1:47800` (port from `%APPDATA%\open-sonar\config.json`). Clients should
read it from `%LOCALAPPDATA%\open-sonar\server.json` (`{"url": "http://127.0.0.1:47800"}`).
Local machine only. No auth. JSON in and out. Errors: HTTP 4xx with `{"error": "message"}`.
Requests from other websites are refused with 403: `Host`, and `Origin` if there is one, must be
`127.0.0.1` or `localhost` with this port. Local programs send no `Origin`. Bodies over 64 KB: 413.

Stability: endpoints marked **stable** keep their shape; new fields may be added, but none are
renamed or removed. Endpoints marked **planned** have a fixed shape but are not built yet; until
they are, they return 404.

Volumes are 0.0-1.0 floats everywhere. Channel ids: `master`, `game`, `chat`, `media`, `aux`, `mic`.
App ids are exe names, matched without regard to case (`Discord.exe` = `discord.exe`);
URL-encode them in paths.

## Sonar-compatible (stable)

Same paths and shapes as SteelSeries Sonar's local API, so a client written for Sonar works with only
the base URL changed: `GET /mode`, `GET /volumeSettings/classic`, `GET /classicRedirections`,
`GET /audioDevices`, `PUT /volumeSettings/classic/{Master|game|chatRender|media|aux|chatCapture}/{Volume|Mute}/{value}`,
`PUT /classicRedirections/{game|chat|media|aux|mic}/deviceId/{deviceId}`.

## Native `/api/v1`

### `GET /api/v1/state` (stable)

Everything the mixer page shows. Poll every 1-2 s.

```json
{
  "enabled": true,
  "channels": [
    {"id": "master", "label": "Master", "volume": 1.0, "muted": false},
    {"id": "game", "label": "Game", "volume": 0.8, "muted": false, "device": "{0.0.0.00000000}.{...}",
     "profile": {"id": "e6979db3-...", "name": "Custom"}},
    {"id": "mic", "label": "Mic", "volume": 0.8, "muted": false, "device": null, "profile": null}
  ],
  "outputs": [{"id": "{0.0.0.00000000}.{...}", "name": "Headphones (6- Arctis Nova 7)", "internal": false}],
  "inputs":  [{"id": "{0.0.1.00000000}.{...}", "name": "Microphone (6- Arctis Nova 7)", "internal": false}],
  "apps": [
    {"exe": "Discord.exe", "name": "Discord", "channel": "chat", "device": "SteelSeries Sonar - Chat", "playing": true,
     "volume": 1.0, "muted": false, "app_volume": 1.0}
  ],
  "defaultChannel": null,
  "eq": {"enabled": false, "available": true, "apps": [], "mic": false, "micAvailable": true},
  "headset": {"connected": true, "battery": 98, "charging": false, "game": 100, "chat": 100, "micMuted": false,
              "settings": {"micVolume": 7, "sidetone": 1, "volumeLimiter": true, "autoOffMinutes": 30,
                           "micLedBrightness": 2, "eqPreset": "Flat", "writable": false}},
  "pendingRestore": 0,
  "manageDefaults": false,
  "windowsDefaults": {"output": "{0.0.0.00000000}.{...}", "communications": "{0.0.0.00000000}.{...}", "input": "{0.0.1.00000000}.{...}"},
  "sonar": {"channelsOnSonar": ["game", "chat", "aux", "mic"], "defaultsOnSonar": true},
  "error": null
}
```

- `enabled`: false means read-only. open-sonar only watches and changes nothing in Windows.
- `channels[].device`: an id from `outputs` (from `inputs` for `mic`); `null` = Windows default.
- `channels[].profile`: the sound profile in use (`null` = none): the one remembered for the
  active device (`deviceProfiles`), else the channel's selected one. Not on `master`.
- `channels[].deviceProfiles` (added 2026-12-21): `{deviceId | "default": profileId}`, profiles
  remembered per device; set with `PUT /api/v1/channels/{id}/device-profile`.
- `master` (since 2026-12-30): with routing on and a real device as Windows' default output, this is
  that device's Windows volume and mute, both ways. While read-only, or when the default output is a
  virtual device, it is open-sonar's own volume.
- `channels[].fallback`, `deviceMissing`, `activeDevice` (added 2026-12-21, not on `master`):
  while the channel's `device` is missing (TV off, dongle unplugged), `deviceMissing` is true and
  the channel plays on `fallback` (`null` = Windows default; also the Windows default if the
  fallback is missing too). `activeDevice` is the id it plays on now (`null` = Windows default).
  It goes back to `device` by itself when that returns.
- `outputs[].about` (added 2026-12-31): `{rate, bits, channels, kind, bus, spatial}` or `null`. `kind` is `headphones`,
  `speakers`, `hdmi`, `digital` or `other`; `bus` is `usb`, `bluetooth` or empty; `spatial` says that Dolby, DTS or Windows
  Sonic is on for it.
- `outputs[].internal`, `inputs[].internal` (added 2026-12-30): a virtual device used as plumbing
  (Sonar's devices, Steam Streaming, VB-Cable). Leave these out of device pickers.
- `apps[]`: apps that have sound open, plus apps that have a channel but are not running
  (those have `device: ""`).
  - `name` (added 2026-12-30): display name from the exe ("Microsoft Edge"), else the exe name
    without `.exe`. The icon is at `GET /api/v1/apps/{exe}/icon` (`image/x-icon`, 64 px; 404 until
    open-sonar has seen the app play once, or if it has no icon).
  - `channel`: `null` = not assigned.
  - `device`: friendly name of the device the app has its sound open on.
  - `playing` (added 2026-12-30): a stream is running right now.
  - `volume` / `muted`: the app's actual Windows session values (after open-sonar's math).
  - `app_volume`: the user's per-app level inside its channel.
  - `profile` (added 2026-12-31): `{id, name}` of the sound profile the app has for itself, else `null`: it sounds like
    its channel.
  - `remembered` (added 2026-12-30): the user placed the app or set its volume. `false` = it only joined
    the channel for new apps; clients can leave those out once they are closed.
- `headset`: `null` when no Nova 7 dongle is plugged in.
  - `connected`: false = headset switched off; the other fields then keep their last known values.
  - `battery`: 0-100. `charging`: bool.
  - `micMuted`: the mic is muted with the headset's own button.
  - `game` / `chat`: ChatMix dial position. Each is 0-100; both 100 = dial centred. Turning the
    dial towards chat lowers `game`, and turning it towards game lowers `chat`.
- `headset.settings`: `writable` is false while GG (or its engine) is running; any field may be
  `null` when unknown.
  - From the headset itself: `micVolume` 0-7, `sidetone` 0-3 (off/low/medium/high),
    `volumeLimiter`.
  - `hasBluetooth` (added 2026-12-30): this model has the next two settings.
  - `bluetoothOnStart` (bool) and `bluetoothCallSound` (game sound during a Bluetooth call: 0
    unchanged, 1 lowered by 12 dB, 2 muted), added 2026-12-30: the value open-sonar last set, else GG's
    database. The headset does not report them reliably.
  - `autoOffMinutes` (0 = never) and `micLedBrightness` 0-3: the value open-sonar last set, else
    GG's database. `eqPreset` (onboard EQ name): GG's database, on a Gen 2 the headset. `onboardEq`: open-sonar can write it.
  - `eqSlots` (added 2027-01-01): null, or on a Nova 7 Gen 2 `[{"name", "flat"}, ...]`, what the headset itself holds for 2.4 GHz and for
    Bluetooth. Empty until it was read, about 10 s after the headset came on.
  - Set them with `PUT /api/v1/headset/settings`.
- `eq`: the sound-profile EQ.
  - `available`: the silent device "Steam Streaming Speakers" is present.
  - `apps`: exe names whose sound is going through the EQ right now.
  - `micAvailable`: VB-Cable is installed.
  - `mic`: apps are hearing the mic through the mic profile right now.
  - `micStatus` (added 2026-12-21): `"running"`, `"running (test)"`, `"idle: nothing is recording
    CABLE Output"`, or `"off: …"` / `"stopped: …"` with the reason.
- `mirrorHeadsetMute` (added 2026-12-21): when true, pressing the headset's mic-mute button mutes
  or unmutes the Mic channel (only when the button changes, so muting from the PC still works).
  A muted Mic channel also stops the processed-mic pipe, so apps on CABLE Output get silence.
- `manageDefaults` (added 2026-12-21): when true (and routing is on), open-sonar keeps Windows'
  default devices on the channels: default output (console + multimedia) = Game's active device,
  default communications output = Chat's, default input (all roles) = Mic's, or CABLE Output while
  mic processing is on. A channel on "Windows default" leaves its role alone. Every change is
  logged. Set with `PUT /api/v1/manage-defaults`.
- `windowsDefaults` (added 2026-12-21, read-only): `{"output", "communications", "input"}`, the
  device ids Windows uses as defaults right now (`null` = none).
- `sonar` (added 2026-12-21): channels whose device is one of Sonar's virtual devices
  (`channelsOnSonar`, display order), and whether Windows' default output or input is one of them
  (`defaultsOnSonar`). Only Sonar devices that are present count. See `POST /api/v1/leave-sonar`.
- `pendingRestore`: number of apps that will be put back on their old device the next time they
  play.

### `GET /api/v1/headset` (stable)

Just the `headset` object above (or `null`). Cheap; fine to poll every second.

### `GET /api/v1/levels` (stable)

Live peak levels, 0.0-1.0 (linear amplitude; the page shows `sqrt(v)` as bar width).
`channels[x]` = the loudest app assigned to that channel; `mic` = the mic channel's device.
Meant for about 150 ms polling while a screen is showing it, and no polling otherwise.
`micProcessed` (added 2026-12-21): peak of the processed mic, what apps on CABLE Output hear (0 when
the mic pipe is not running). `?micTest=1` keeps the processed-mic pipe running for 3 s (send it
with every poll while a "test mic" view is open).

```json
{"master": 0.31, "channels": {"game": 0.0, "chat": 0.12, "media": 0.31, "aux": 0.0, "mic": 0.02},
 "apps": {"Discord.exe": 0.12, "Spotify.exe": 0.31}}
```

### Setups (desk / TV) (stable)

A setup is a saved device for each channel; applying one switches every channel at once.

- `GET /api/v1/setups` returns
  `{"setups": [{"name": "Desk", "devices": {"game": "<id>", ..., "mic": "<id>"|null}}], "active": "Desk"|null}`.
  `active` is the setup that matches the current channel devices, if any.
- `PUT /api/v1/setups/{name}` saves the current channel devices under `name` (overwriting any
  setup with that name) and replies with the list.
- `POST /api/v1/setups/{name}/apply` sets every channel's device from the setup and replies with
  the full state.
- `DELETE /api/v1/setups/{name}` replies with the list.

### `PUT /api/v1/channels/{id}` (stable)

Body: any of `{"volume": 0.5, "muted": true, "device": "<id>" | null, "fallback": "<id>" | null}`, and for game, chat,
media and aux (added 2026-12-30) `"boost"` (0-12 dB above 100%), `"spatial"` (bool), `"width"` (0-100, focused to immersive) and `"distance"` (0-100, close to
far; added 2026-12-31). These work while EQ is on. Spatial on Game also takes real 7.1 where the silent device is set to it (`PUT /api/v1/surround`).
`"balance"` (-100 left to 100 right, 0 = middle) and `"mono"` (bool), added 2026-12-31 for the same channels: balance only makes a
side quieter. While `mono` is true, `spatial` has no effect.
`device` and `fallback` are not allowed on `master`. Replies with the full state.

Two outputs at once (added 2026-12-31), for game, chat, media and aux: `"second": "<output id>" | null` also plays the channel
there, and `"outs": [{"volume": 0-1, "muted": bool, "delay": 0-500}, {...}]` is what `device` and `second` have for themselves;
fields left out stay as they are. Both are in `channels[]` of the state. It needs a real `device` (not `null`) and the EQ
on. While one of the two is missing the other goes on without a break, and `activeDevice` is the one that plays.

Mic mute = `PUT /api/v1/channels/mic {"muted": true}`. This mutes the Windows mic device. The
headset's own mute button is reported as `headset.micMuted`; the button can't be set from the PC.

### `POST /api/v1/walk` (added 2026-12-31)

`{"channel": "game" | "chat" | "media" | "aux" | null}`: footsteps that walk around you, with that channel's preset, effects,
volume, mute and device. Ask again every second: without that they stop after 2.5 s; `null` stops them at once. Replies with
`{"at": 0-1, "seconds": 12, "around": bool}`: how far into a lap what is heard now is. `around`: clockwise from the front
at `at` x 360 degrees (7.1); else stereo, between the left and the right speaker at sin(`at` x 2 pi).

### `PUT /api/v1/channels/{id}/device-profile` (stable, added 2026-12-21)

Body: `{"device": "<device id>" | null, "profile": "<profile id>" | null}`. Remembers (or with
`profile: null` forgets) the profile this channel uses while it plays on `device` (`null` =
Windows default). It switches by itself when the active device changes, fallback included. 404
for a profile that is not on this channel. Replies with the full state.

### `PUT /api/v1/show-profile-name`, `PUT /api/v1/autostart` (added 2026-12-30)

Body: `{"enabled": bool}`; both reply with the full state (`showProfileName`, `autostart`). The first shows a keyboard
profile's name on the keyboard's screen for two seconds when it changes. The second is "Start with Windows"; 409 when
Task Manager has it turned off. The state also has `version` and `keyboards`: `[{"name", "link", "battery", "charging",
"profile"}]`, where `battery` is null if unknown and `profile` is the one in use now.

### `PUT /api/v1/shortcut-lights`, `PUT /api/v1/device-looks` (added 2026-12-30)

`{"enabled": bool}`: while Ctrl, Alt or Win is held, only the keys that do something in the app in front are lit
(`src/shortcuts.rs`). `lightsMs` in `GET /api/v1/gear` is how long the last change took to reach the keyboard.

`{"device": "Headphones (7- Arctis Nova 7)", "look": {"icon": "headset" | null, "name": "My headset" | null}}`: icon and name
for a device in open-sonar only. Both null = automatic. In the state as `deviceLooks`, by name without the port number.

### `GET /api/v1/pets`, `PUT` and `DELETE /api/v1/pets/{name}` (added 2026-12-30)

Figures for keyboard screens. Body: `{"idle": [...], "typing": [...], "sleep": [...]}`, each up to 12 pictures as hex like
`frames` of the screen, `idle` at least one. One shows with `PUT /api/v1/gear/{name}/screen`
`{"mode": "pet", "pet": "<name>", "petInfo": bool}`; `petInfo` puts the clock or the typing speed beside it.

### `DELETE /api/v1/apps/{exe}` (added 2026-12-30)

Forgets the app's channel and volume. The next time it plays it counts as a new app. Replies with the
full state.

### `PUT /api/v1/apps/{exe}` (stable)

Body: any of:
- `"channel": "game" | "chat" | "media" | "aux" | null` (`null` = remove from its
  channel; it then also stays out of the channel for new apps)
- `"volume": 0.0-1.0` (per-app level inside the channel; 1.0 = follow the channel)
- `"profile": "<profile id>" | null` (added 2026-12-31): a sound profile for this app alone, one of its channel's; 404 for
  any other. It comes before the one for the device and the channel's own, and is forgotten when the app moves to another
  channel or the profile is deleted.

A key left out is left unchanged. Replies with the full state. Final session volume = `volume` ×
channel × master × ChatMix (master is left out on the default output, where Windows applies it; ChatMix is the
headset's dial and counts only for what plays on the headset).

### `PUT /api/v1/default-channel` (stable)

Body: `{"channel": "game" | "chat" | "media" | "aux" | null}`. Apps without a channel join this
one the first time they play, and that choice is remembered for each app. `null` = leave new apps
alone. Replies with the full state.

### `PUT /api/v1/eq` (stable)

Body: `{"enabled": bool}`. Turns sound profiles on or off. When on, apps in channels that play
straight to a real device (not one of Sonar's) and have a profile selected:
- play into Steam Streaming Speakers;
- are re-played by open-sonar with the profile's EQ and overall gain, plus a limiter.

Each app moves the next time it opens its sound. This adds about 40-50 ms of delay.

Mic, when VB-Cable is installed and the mic channel is a real mic (not Sonar's): apps in channels
record from "CABLE Output". open-sonar plays the real mic into it through the mic profile (noise
cancelling, gate, EQ, level control). Replies with the full state.

### `PUT /api/v1/enabled` (stable)

Body: `{"enabled": bool}`. Routing on/off. Replies with the full state.

### `PUT /api/v1/headset/settings` (stable, added 2026-12-21)

Body: any of `{"sidetone": 0-3, "micVolume": 0-7, "autoOffMinutes": 0-90, "micLedBrightness": 0-3,
"volumeLimiter": bool, "bluetoothOnStart": bool, "bluetoothCallSound": 0-2}`. Sent to the headset within about 0.4 s (only while it is on), saved, and
sent again each time the headset comes on. 400 on a bad value, 409 while GG is running. Replies
with the full state; `headset.settings` shows the values read back from the headset shortly after.

The Bluetooth fields (added 2026-12-30) answer 400 unless `headset.settings.hasBluetooth` is true.
Changing `bluetoothOnStart` also saves the headset's current settings in the headset, because it is
used before open-sonar can send it again. Byte layout from HeadsetControl's notes and the Linux
kernel's hid-steelseries patches. On a 22A1 (Nova 7 Gen 2) muting game sound in a call and
Bluetooth on at start both work.

### `GET /api/v1/gear` (added 2026-12-30)

`{ggRunning, devices: [...]}`: the SteelSeries devices that are plugged in (looked for every 5 s).
Each has `name`, `kind` (`keyboard` / `headset` / `mouse` / `other`), `ids` (USB product ids), `link`
(`"cable"`, `"receiver"` or null when off or asleep), `battery`, `charging`, `lightKeys` and
`actuationKeys` (USB key codes that can be set; empty = no control), `storedActuation` (what GG last
stored, in tenths of a mm), `supported`, `tested`, `error`, and open-sonar's own settings: `light`
(`{brightness, keys: {code: "rrggbb"}}`) and `actuation` (`{code: tenths of a mm}`), each null until set.
They are those of the active profile.

Keyboards also have `profiles` (`[{name, apps: [exe], light}]`, at least one), `activeProfile` (the one the user
chose) and `linkedProfile` (the one used now because one of its apps is in front, else null). Other devices
have `[]`, null and null. `ownLevel` is true for keyboards with a brightness level and shortcuts of their own:
their `brightness` is the same in all profiles, in steps of 10, and SteelSeries key + F9 / F11 / F12 change
`activeProfile` and `brightness`. `themes` next to `devices` has the user's own color themes.

### `PUT` and `DELETE /api/v1/themes/{name}` (added 2026-12-30)

Body of `PUT`: `{"how": text, "colors": ["#rrggbb"]}` adds a theme. `how` is `right`, `down`, `diagonal`,
`mix` (2-6 colors) or `caps` (3: letters, others, accents); or `keys`, with `keys` (`{code: "#rrggbb"}`)
instead of `colors`. `"replaces": name` puts it in the place of that theme. Only stored: the page works out
the key colors and sends them to `light`. 400 on a bad value or a name that is taken, 404 when there is
nothing to delete. Replies like `GET /api/v1/gear`.

### `GET /api/v1/community-gifs/{file}` (added 2026-12-30)

A picture of the collection at nlog.us, fetched from there now (at most 3 MB, 15 s). `file` is 32 hex digits
and `.gif`, `.png` or `.jpg`. 502 when the site does not give it.

### `PUT /api/v1/gear/{name}/light` (added 2026-12-30)

Body: `{"color": "#rrggbb", "keys": [codes]}` and / or `{"brightness": 0-100}`, or `{"off": true}` to
return to the keyboard's stored lighting. Without `keys` it changes every key. `{"colors": {"code":
"#rrggbb"}}` gives each key its own color. Changes the active
profile, also while a linked one is in use. 400 on a bad value, 404
for an unknown device, 409 while GG is running. Replies like `GET /api/v1/gear`.

### `PUT /api/v1/gear/{name}/actuation` (added 2026-12-30)

Body: `{"mm": 0.1-4.0, "keys": [codes]}`. Without `keys` it changes every adjustable key. `{"points":
{"code": mm}}` gives each key its own depth. Same errors.

### `PUT /api/v1/gear/{name}/rapid` (added 2026-12-31, untested)

Rapid trigger, on models with it: `{"mm": 0.4, "keys": [26, 4]}`, or `{"off": true}`. Without `keys` it is for all of them.

### `PUT /api/v1/gear/{name}/remap` (added 2026-12-31)

What keys do instead, in the active profile: `{"keys": [57], "do": {"keys": [224]}}` makes Caps Lock a Ctrl key;
`"do": null` makes them themselves again. `do` is one of:

| | |
|---|---|
| `{"keys": [224, 6]}` | USB key codes: one key, or Ctrl, Shift, Alt and Win (224-227, right 228, 229, 231) and then a key. `[]` = nothing |
| `{"media": "playPause"}` | or `next`, `previous`, `stop`, `volumeUp`, `volumeDown`, `mute` |
| `{"open": "C:\\Games\\game.exe"}` | an app, file or folder that is there, by its full path |
| `{"profile": "FPS"}` | that profile, on every keyboard here that has one with this name |
| `{"action": "micMute"}` | `{channel}Up`, `Down`, `Mute` or `Preset` (the next one of your own presets), `masterUp`, `masterDown`, `masterMute`, `chatMixGame`, `chatMixChat`, `cycleOutput` |

Each device in `GET /api/v1/gear` has `remap` (`{code: do}`). It also works while GG runs: nothing is sent to the
keyboard. 400 with the reason for keys that cannot be changed (SteelSeries key, right Alt) or sent (Win+L,
Ctrl+Alt+Del, right Alt).

### `PUT /api/v1/remaps` (added 2026-12-31)

Body `{"enabled": bool}`: off makes every key itself again at once; the remaps stay stored. `remaps` in
`GET /api/v1/gear` is `{"enabled", "blockedBy"}`; `blockedBy` is the last app in front that runs as administrator
(Windows keeps remaps away from it), or null. Replies like `GET /api/v1/gear`.

### `GET` and `PUT /api/v1/gear/{name}/screen` (added 2026-12-30)

The keyboard's screen in the active profile. `PUT` takes any of these fields and replies like
`GET /api/v1/gear`, where `screen` has the number of `frames` and `now`: the picture on the keyboard, or
null while the screen is the keyboard's own. `screen` is null for devices without one.

- `mode`: `off` (the keyboard's own), `picture` or `live`. `idleMins` 0-120: dark after that long without
  keyboard or mouse, 0 = never.
- `picture`: `frames` (up to 40, more than one is an animation) and `delayMs` 100-10000 between them. A
  frame is 128 x 40 pixels, one bit each, row by row with the left pixel in the high bit: 640 bytes as hex.
- `live`: `items`, in order, any of `clock`, `date`, `media` (what is playing), `pc` (CPU, GPU, memory),
  `headset` and `keyboard` (batteries), `profile`, `mic` (on or muted), `chatmix` (the headset's dial), `wave`
  (bars that move with the sound), `text` (the field `text`, up to 40 characters). `media`, `pc`, `chatmix`
  and `wave` are pages of their own, the others share pages of `perPage` 1-3. More than one page: next after
  `pageSecs` 2-60. What is unknown now is skipped. `volume`: show volume changes for two seconds. `font`:
  `clean`, `tech` or `mono`. `invert`: black on white.

400 on a bad value, 404 for an unknown device, 409 while GG is running.

### `POST /api/v1/gear/{name}/profiles` (added 2026-12-30)

Body: `{"name": text, "from": profile}`. Adds a profile with the colors and actuation of `from`, or with
nothing set when `from` is missing or null. It does not become active, and linked apps are not copied.

All four profile requests reply like `GET /api/v1/gear`. Names are 1-40 characters and compared without
case. Errors: 400 on a bad value or a name that is taken, 404 for an unknown device or profile, and 409
while GG is running, only if the keyboard would get other colors or actuation right away.

### `PUT /api/v1/gear/{name}/profiles/{profile}` (added 2026-12-30)

Body: any of `{"name": text, "active": true, "apps": [exe]}`. `apps` replaces the list of linked apps
(such as `game.exe`); an app belongs to one profile, so it leaves any other. While a linked app is in
front its profile is used; `activeProfile` does not change.

### `DELETE /api/v1/gear/{name}/profiles/{profile}` (added 2026-12-30)

If it was active, the first remaining profile becomes active. 400 for the only profile.

### `POST /api/v1/gear/{name}/import-gg` (added 2026-12-30)

No body. Adds the configurations GG has stored for this keyboard as profiles: names and actuation, no
colors. Names already there are skipped. The reply also has `imported` (how many were added). 404 if GG
has none.

### `PUT /api/v1/manage-defaults` (stable, added 2026-12-21)

Body: `{"enabled": bool}`. Turns `manageDefaults` on or off. Turning it off leaves the defaults as
they are. Replies with the full state.

### `PUT /api/v1/hotkeys` (stable, added 2026-12-21)

State has `hotkeys: {"enabled": bool, "keys": {action: "Ctrl+Alt+M", ...}, "failed": [action]}`
(`failed` = taken by another program). Actions: `micMute`, `gameUp`, `gameDown` (Game volume
±5%), `mediaUp`, `mediaDown`, `cycleOutput` (Game + Media to the next present output whose name
contains one of config `cycle_outputs`, default Arctis Nova 7 then SAMSUNG). Body: any of
`{"enabled": bool, "keys": {action: combo | null}}`; a combo is modifiers (Ctrl, Alt, Shift, Win)
plus one key (letter, digit, F1-F24, Up, Down, Left, Right, PgUp, PgDn, Home, End, Space, Insert,
Delete). 400 on an unknown action or bad combo. Replies with the full state.

400 too when the combination is in `keyActions`.

### `PUT /api/v1/key-actions` (added 2026-12-31)

More combinations: `{"keys": "Ctrl+Alt+P", "do": {...}}` with a `do` as for `remap` above; `"do": null` removes it,
`"replaces": "Ctrl+Alt+K"` takes the place of that one. State has them as `keyActions: {combo: do}`; one that another
program already uses is in `hotkeys.failed`. They are on while `hotkeys.enabled` is. A `do` with `keys` is sent when
the combination is let go. 400 with the reason if the combination is used already. At most 50. Replies with the
full state.

### `PUT /api/v1/notifications` (stable, added 2026-12-21)

State has `notifications: bool`. Body `{"enabled": bool}`. Tray notifications: headset battery at
15% or lower (once until it charges), headset turned off / on, a channel's device unavailable
(playing on its fallback) and back, and hotkey actions (mic mute, output switch). At most one per
kind every 30 s. Replies with the full state.

### `PUT /api/v1/night` (added 2026-12-31)

`{"enabled": bool, "strength": 0-100}`, either field. Night mode: in every output channel quiet sounds go up and loud ones
down at once, each app by itself. It replaces a profile's `smartVolume` while it is on and needs the EQ on. Replies with the full
state, which has `night` with the same fields.

### `PUT /api/v1/ducking` (stable, added 2026-12-21)

State has `ducking: {"enabled", "amountDb", "threshold", "game", "active"}`. While an app in the
Chat channel plays above `threshold` (peak 0..1, default 0.03), Media (and Game when `game`) is
turned down by `amountDb` (default 12, max 40) within 100 ms, held 350 ms after the voice stops,
then brought back over about 0.4 s. `active` = ducking right now. Body: any of those fields
(except `active`). Replies with the full state.

### `PUT /api/v1/monitor` (stable, added 2026-12-21)

State has `monitor: {"enabled", "level"}`. Mic monitor: the processed mic (what apps hear) also
plays on the Chat channel's device at `level` (0..1), so you hear yourself. Keeps the mic pipe
running while on. Body: `{"enabled"?: bool, "level"?: number}`. Replies with the full state.

### `PUT /api/v1/surround` (stable, added 2026-12-21)

State has `surround: {"enabled", "sinkChannels", "apps"}`. Virtual 7.1 for the Game channel: Game
apps on the EQ are captured as 7.1 and mixed for headphones (`dsp::Surround`). Only active while
Steam Streaming Speakers is set to 7.1 in Windows (`sinkChannels` = 8; the one Windows setting:
Sound settings › More sound settings › Playback › Steam Streaming Speakers › Configure › 7.1
Surround). `apps` = Game apps running in 7.1 now. Body `{"enabled": bool}`.

### `PUT /api/v1/headset/eq` (untested, added 2026-12-21)

Writes the headset's onboard EQ (10 bands, -10..+10 dB in 0.5 steps). Body: `{"flat": true}`,
`{"bands": [10 numbers], "name"?: "..."}`, or `{"channel": "media", "profile": "<id>"}` (that
profile's 10 band gains; disabled bands count as 0). Saved and sent again whenever the headset
comes on; `headset.settings.eqPreset` then shows its name. 409 while GG runs.

Untested: the byte layout is from HeadsetControl's notes and nobody has confirmed it on a headset. A reply of 200, or
the name in `eqPreset`, only says that it was sent.

**Nova 7 Gen 2** (since 2027-01-01) has another format (see "Headset EQ" in [GEAR.md](GEAR.md)) and two EQs:
`"for": "2.4ghz"` (default) or `"bluetooth"`; the other models answer 409 to `bluetooth`. A profile keeps its own frequencies, and a low-pass or
high-pass band is refused (400). If it boosts anything, a band that does nothing becomes a shelf that lowers everything by as
much, so that loud music does not distort. The reply comes after about 2 s, when the headset was read back and holds the EQ. It
stays in the headset and is not sent again. 409 when the headset is off or holds something else afterwards; the old EQ is
then put back. What the headset held before the first write is kept in `%APPDATA%\open-sonar\headset-eq-backup.json`.

### `GET /api/v1/doctor` (stable, added 2026-12-21)

Read-only health checks (takes about 1.5 s; changes nothing):
`{"version": "0.1.0", "checks": [{"status": "pass"|"warn"|"fail"|"info", "check": "Routing", "detail": "on"}, ...]}`.
Checks: routing, each channel's device, Windows defaults, hotkeys, headset, processed mic,
VB-Cable, EQ (which apps go through it), log file, Start with Windows, watchdog, SteelSeries GG,
CPU (1.5 s sample) / RAM. `open-sonar-cli doctor` prints the same in a terminal.

### `PUT /api/v1/trials/{id}` (stable, added 2026-12-21)

The page's "Try it" checklist. State has `trials: {id: {"result": "works"|"problem"|"", "note": "...", "at": "2026-12-21 15:55:44.979"}}`.
Body `{"result": ..., "note"?: "..."}`. Ids used by the page: micTest, hearMyself, ducking,
hotkeys, notifications, fallback, devicePin, headsetSettings, onboardEq, mirrorMute, defaults,
surround, impactNoise, crashRecovery, reboot, longListen, appPreset, twoOutputs, walk, nightMode. Replies with the full state.

### `PUT /api/v1/mirror-headset-mute` (stable, added 2026-12-21)

Body: `{"enabled": bool}`. Turns `mirrorHeadsetMute` on or off. Replies with the full state.

### `POST /api/v1/leave-sonar` (stable, added 2026-12-21)

Body: `{"output": "<output device id>", "input": "<input device id>"}`. Moves every channel that
is on one of Sonar's devices to `output` (the mic to `input`), and makes remembered original
devices that are Sonar's go back to the Windows default instead. `output` is required when an
output channel is on Sonar, `input` when the mic is; neither may be a Sonar device (400 otherwise).
Does not touch GG or Windows' default devices. Replies with the full state.

### `POST /api/v1/quit` (stable, added 2026-12-21)

Quits open-sonar like the tray's Quit (apps leave the silent EQ device first; the watchdog does not
restart it). Reply: `{"ok": true}`, then the process exits within about 3 s. Used by
`scripts/install.ps1` to update the installed copy.

### `POST /api/v1/report` (added 2026-12-31)

Opens the problem report in a window of its own (`report.ps1` next to the exe). Nothing is sent. `eq.gaps` in the state
counts gaps in the sound that could be heard since the start.

### `POST /api/v1/reset-routing` (stable)

Turns routing off and puts every app back on the device it used before open-sonar moved it.
Reply: `{"ok": true}`.

### `GET /api/v1/events` (stable, added 2026-12-21)

Server-Sent Events (`text/event-stream`) so clients do not have to poll:
- `event: state`: the full `GET /api/v1/state` object (one line of JSON in `data:`), sent on
  connect and within about 25 ms of a change.
- `event: headset`: the `GET /api/v1/headset` object (or `null`), sent on connect and when it
  changes (battery, ChatMix, mute, settings). The state event carries the headset too.
- A `: ping` comment after 15 s without events.

At most 8 streams at once; more get 503 `{"error": ...}`. A closed stream frees its slot within
about 15 s.

`GET /api/v1/events?levels=1` (added 2026-12-31) also sends `event: levels`, the `GET /api/v1/levels` object, up to ten times
a second while it changes. Cheaper than polling it.

```
event: state
data: {"enabled":false,"channels":[...],...}

```

## Sound profiles

Mirrors Sonar's per-channel configs (game, chat, media, aux and mic each have their own list).
On first start open-sonar copies them, read-only, from Sonar's database (Sonar's own files are
never written), along with the profile Sonar has selected on each channel.

Selecting a profile takes effect for channels running through the EQ (`PUT /api/v1/eq`).

Applied:
- the 10-band parametric EQ and overall gain
- bass/treble/voice clarity (approximated: shelf 120 Hz, shelf 6 kHz, peak 3 kHz)
- smart volume and volume stabilizer (slow automatic level)
- noise cancelling / reduction (RNNoise)
- noise gate
- impact noise reduction (clicks and bumps are turned down for 30 ms; adds 5 ms of mic delay)

Not applied: virtual surround, echo cancelling.

### `GET /api/v1/profiles/{channel}` (stable)

```json
{
  "selected": "2b788628-...",
  "profiles": [
    {"id": "2b788628-...", "name": "Custom", "preset": false, "source": "sonar"},
    {"id": "f3a1...", "name": "Music: Deep Bass", "preset": true, "source": "sonar"}
  ]
}
```

### `PUT /api/v1/profiles/{channel}/selected` (stable)

Body: `{"id": "<profile id>"}`. Replies with the `GET /api/v1/profiles/{channel}` object.

### `GET /api/v1/profiles/{channel}/{id}` (stable)

```json
{
  "id": "...", "name": "Custom", "channel": "media",
  "enabled": true,
  "gain": 0,
  "eq": [
    {"enabled": true, "type": "peakingEQ", "frequency": 1000, "gain": 0, "q": 0.7071}
  ],
  "bass": 0, "treble": 0, "voiceClarity": 0
}
```

- `eq` always has 10 entries.
- `type`: `peakingEQ`, `lowShelving`, `highShelving`, `lowPass` or `highPass`.
- `gain` is in dB. `bass`, `treble` and `voiceClarity` use the same units as Sonar.
- Mic and chat profiles also carry `noiseGate` (value = threshold in dB), `noiseReduction`,
  `noiseCancelling`, `impactNoiseReduction` and `volumeStabilizer` (value 0-1). Each is `{"enabled": bool, "value": number}`.
- Output profiles carry `smartVolume`: `{"enabled": bool, "loudness": "quiet"|"balanced"|"loud"}`.
- Fields a profile doesn't have are left out.

### `POST /api/v1/profiles/import` (stable)

Copies Sonar's profiles again (replaces the ones imported earlier; user profiles are kept).
Reply: `{"count": 413}`.

### `POST /api/v1/profiles/{channel}` (stable)

Body: `{"from": "<profile id>", "name": "My EQ"}` (`name` optional). Creates a user copy
(`source: "user"`) and replies with its detail. The copy is not selected automatically.

### `PUT /api/v1/profiles/{channel}/{id}` (stable)

Edits a **user** profile. Body: any of `name`, `enabled`, `gain`, `eq`, `bass`, `treble`,
`voiceClarity` (dB; 0 = off), `noiseGate`, `noiseReduction`, `noiseCancelling`,
`impactNoiseReduction`, `volumeStabilizer` (partial `{"enabled", "value"}`), `smartVolume` (partial
`{"enabled", "loudness"}`).
- `eq` is a list of up to 10 band objects, applied by position; `{}` leaves a band unchanged.
- Gains are clamped to ±24 dB, frequency to 20-20000 Hz, `q` to 0.1-10.
- Presets and profiles imported from Sonar reply 409: copy them first.
- Replies with the detail. A change applies live to apps already going through the EQ.

### `DELETE /api/v1/profiles/{channel}/{id}` (stable)

Deletes a user profile; if it was selected, the channel has no profile afterwards. Replies with
the `GET /api/v1/profiles/{channel}` object.
