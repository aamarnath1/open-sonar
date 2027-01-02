# open-sonar: user guide

open-sonar replaces SteelSeries Sonar. It sorts your apps into channels (Game, Chat,
Media, Aux, Mic), sends each channel to the device you choose, and can run your sound profiles (EQ)
and process your mic.

## Tray icon

- **Left-click**: opens the mixer page in your browser (http://127.0.0.1:47800).
- **Right-click**:
  - Game output / Media output: switch quickly, e.g. headset ↔ TV.
  - Mute mic.
  - Routing on: off means read-only; open-sonar then changes nothing in Windows.
    The mic cannot be muted here meanwhile.
  - Start with Windows.
  - Reset routing: puts every app back where it was and turns routing off.
  - Quit.
- **Hover**: battery, ChatMix and the headset's mute.

## Mixer page

Each channel is a row: volume, mute, and the icons of its apps. **Click a row** and everything else about that
channel opens beside it.

- **Plays on**: the device. Virtual devices (Sonar, Steam Streaming, VB-Cable) are left out.
  The line under it says what the device is and how Windows runs it, and warns when that can sound odd (a DAC's rate is
  set in Windows: Sound settings › the device › Format).
- **Also play on**: a second device for the channel, for example the TV next to the headset. Each has its own volume, mute
  and **Later by** (up to half a second). open-sonar cannot know how late a TV is: in one room you hear an echo until you
  make the faster one later. Turn off or unplug one, and the other goes on. It needs presets and sound effects turned on
  and a device chosen, not "Windows default". Spatial audio is the same on both, so it suits two headphones best.
- **Sound**: how it sounds, see below.
- **Apps**: each app's own volume and channel. You can also drag an app's icon onto another row, or onto **No
  channel**. An icon with a colored edge is playing now. An app shows a letter until open-sonar has seen it play once.
- **More options**: where the channel plays **if its device is missing** (e.g. the TV is off), and **Always use this
  sound on** this device.
- **Remembered, not open now**: apps you put in this channel yourself. They come back to it when you open them; ×
  forgets one. Apps that only joined because of "New apps go to" are not listed once they are closed.
- **Master** is the Windows volume of your default output. The keyboard's volume keys, Windows' own
  slider and Master all move together, and channels on other devices follow by the same amount.
  Windows remembers a volume per device, so Master can jump when the default output changes; channels
  on other devices stay as loud as they were.
- **Setups**: save every channel's device under a name (Desk, TV) and switch them all with one
  click.
- **On / Paused** (top right): paused, open-sonar changes nothing in Windows.

Hotkeys, notifications, the channel for new apps and the checks are on the **Settings** page, and so are light and dark, and
an icon and a name for each of your devices.

## EQ and sound profiles

- Pick a **Preset** in a channel; type to search. **Edit EQ** opens its curve: drag a point up for louder, down for
  quieter, sideways for the pitch. The names under it say what is where (rumble, bass, warmth, voices, footsteps,
  detail, sparkle). Double-click puts a point back to 0. A ready-made preset stays as it is: your change becomes your
  own copy, which you can rename.
- **A preset per game**: under Apps, each app has **Sounds like Game** (or its channel). Choose a preset there and only
  that app gets it, whenever it plays, in front or not. It comes before the preset for the device and the channel's.
  **Edit** next to it changes that app's sound; the editor always says whose sound you change. An app that is playing may switch
  only when it opens its sound again. If a launcher and the game it started have different presets, the
  launcher plays without one until the game is closed.
- **+ New preset** (top of the preset list) makes one of your own from what you hear now: name it, and change it.
- **Share** copies a preset as a code. **Add from a share code** (at the end of the preset list) shows the curve before you
  keep it. Color themes have the same in My gear. Nothing is uploaded.
- **Spatial audio** is for headphones: sound comes from around you instead of from inside your head. Pick a place (Close
  up, Natural, Immersive, Cinema, Concert), or drag a speaker on the map: around you is focused to immersive, away
  from you is close to far. The sliders do the same.
  **Hear it walk** plays footsteps with the channel's real settings, and a dot on the map shows where they are. Move the
  sliders meanwhile. Without 7.1 the sound is stereo, so they go from left to right only. They stop when you leave the page.
  Only real 7.1 (below) can put sounds behind you. Does the game have 3D sound of its own (HRTF, as in CS2 and Valorant)?
  Use that and leave Spatial audio off: two at once blur where sounds come from.
- **Smart volume** (Edit EQ) turns quiet parts up and loud parts down over a few seconds. Low, medium and high is how loud
  it all ends up. Leave it off in shooters: it hides how far away a sound is.
- **Balance** makes one side quieter, never the other one louder. Double-click puts it back in the middle.
- **Mono** plays the same in both ears, for listening with one. Spatial audio is off for that channel meanwhile.
- **Night mode** (Settings) turns quiet sounds up and loud ones down at once, for late hours, in all channels but the mic. It
  replaces Smart volume while it is on. Each app is handled by itself: a loud game does not turn your music down. Your
  volume sliders work as before. It hides how far away a sound is, so leave it off in shooters.
- **Volume boost** goes above 100%. Loud peaks are held back so that it does not crackle.
- Presets and sound effects can be turned off for all channels: Settings › **Presets and sound effects**. While they are on, the
  apps play through open-sonar, which adds about 40-50 ms. Apps join the next time they start playing.
- **Always use this preset on** (More options) remembers the sound for the device the channel is on now. Example:
  Media gets a "TV" sound on the TV and "Flat" on the headset, and it switches by itself.
- **Real 7.1** for Game, with Spatial audio on. In Windows: Sound settings › More sound settings ›
  Playback › Steam Streaming Speakers › Configure › 7.1 Surround. Then restart
  the game.

## Mic

- With the sounds on and a voice sound chosen, your mic goes through noise cancelling, gate, EQ and level
  control. Apps hear it as **CABLE Output**, which is also the Windows default mic.
- **Test mic** (click the Mic row) shows the raw mic next to what apps hear. The line under it says
  whether processing is running, and why not if it isn't.
- **Hear myself** plays your processed mic in the headset at the level you set.
- **Headset mute button also mutes the Mic channel** (My gear › headset).
- **Click / bump reduction**: turn it on in your mic profile (**Edit EQ**).

## Handy extras

- **Hotkeys** (they work in games too):
  - Ctrl+Alt+M: mute the mic.
  - Ctrl+Alt+Up / Down: Game volume.
  - Ctrl+Alt+PgUp / PgDn: Media volume.
  - Ctrl+Alt+O: move Game + Media between the headset and the TV.
  - Muting the mic and switching the output play a short sound (falling = muted, rising = unmuted,
    one note on the new device = switched).
  - Change them under Settings: click a field and press the new combination. Red means another program already uses that combination.
  - **+ Add** makes your own: a combination that opens an app or file, runs a Windows shortcut, presses a media
    key, switches the keyboard profile, or changes volumes, ChatMix, outputs and presets.
- **Notifications**: battery low, headset off/on, a device missing (and where the sound went),
  and back again.
- **Ducking**: lowers Media (and Game if you want) while someone talks in Chat.
- **Keep Windows' default devices on the channels**: system sounds and calls follow Game and Chat.
  The default mic follows Mic (CABLE Output while processing is on).

## Headset (Arctis Nova 7)

**My gear > Arctis Nova 7** has three groups: the microphone (volume, sidetone, light, mute button), sound
(limiter, EQ in the headset), and power and Bluetooth (auto-off, Bluetooth on at start, PC sound during phone
calls). It says when the Mic channel uses another microphone, and can switch it to the headset's.
**Voice sound and noise reduction** opens the Mic channel's sound profile in the mixer.
open-sonar remembers these and sends them again whenever the headset turns on. They can't be changed while
SteelSeries GG is running.

**EQ in the headset** (untested) writes the EQ bands of one of your profiles, or of a preset a channel uses now, into the headset itself, so they also work
without the PC; **Flat** resets it. A Nova 7 Gen 2 keeps one for the PC and one for Bluetooth. For the phone there is a
quicker way: **Use this preset** under the preset of the Media channel in the mixer. Presets that boost
something come out a little quieter there, so that they do not distort. Sound from the PC gets
the headset's EQ on top of your mixer presets, so keep the one for the PC flat if you use those.

## Keyboard (My gear)

- **Profiles** are the cards at the top. Each has its own colors, actuation and screen, and is saved. Click
  one to use it; what you change below is kept in it. **+ New profile** starts as a copy of the current one.
- **+ Add an app**: the keyboard uses this profile while that app is in front, and goes back to the one you
  picked afterwards. A profile can have several apps; an app belongs to one profile. Click an app to take it
  out. The card marked **ON NOW** is the one on the keyboard. Only the app you are working in counts, not
  one that is just open on another monitor.
- **From the keyboard** (wireless Apex models): **SteelSeries key + F9** goes to the next profile. The first
  five cards are C1 to C5; after your last one it starts again. It also works while a linked app is in front,
  until you go to another app. Picking a card changes the number on the keyboard too. **SteelSeries key + F11
  / F12** and the **Brightness** slider are the same level, for all profiles.
- **Themes** (under Color) color the whole keyboard, or only the keys you selected. **+ New theme** makes
  your own: 2-6 colors and how they lie on the keys, or the colors that are on the keyboard now. The page
  shows it while you make it. Your themes work in every profile; **Edit** changes or deletes one.
- **Kinds of press** (under Actuation) are the five kinds of press depth, from hair trigger to safe. The keys
  have the same colors. Select keys and click a kind to use it.
- **For your game** (under Actuation) sets every key's press depth for a kind of game. Light keys react
  sooner; deep keys are hard to press by accident. They are starting points: change single keys after.
- **Undo** goes back to what you had, also after trying several. To keep a setup per game, make a
  profile for it.
- **Keys** changes what a key does: another key, a combination, a media key, a Windows shortcut, an app or file, a
  keyboard profile, something in open-sonar, or nothing. Click a key, choose, **Set**; **Itself again** undoes it.
  It is part of the profile, so it can switch with the game. **Use changed keys** turns all of them off and on.
  - It happens in Windows, not in the keyboard: only while open-sonar runs, and on every keyboard of this PC.
    You need a SteelSeries keyboard in My gear to keep the profiles in.
  - Your hotkeys keep working: with Ctrl+Alt held, M still mutes the mic when M alone is another key.
  - Not possible: the SteelSeries key, right Alt (AltGr), Win+L, Ctrl+Alt+Del, password screens, and apps that run
    as administrator. My gear says so after such an app was in front.
  - Some games ignore keys sent by software, and some do not allow them. Windows marks such keys; open-sonar does
    not hide it.
  - open-sonar looks at each key press to see whether you changed that key. It does not keep or send what you type.
- **Screen** (models with one) is part of the profile. The keyboard gets its own screen back when
  open-sonar quits.
  - **Live info**: click what you want to see; the numbers are the order. If it does not fit on one page,
    the pages take turns. "Now playing" works with any app Windows shows media controls for.
  - **Picture or GIF**: use a ready-made animation, your own file, or a community GIF. Those come from
    [nlog.us](https://www.nlog.us/ps/steelseries_oled_gifs.html) when you open the list; they are not part of
    open-sonar. Every picture becomes pure black and white. **Brighter** lights more of it, **Dots for
    shades** suits photos.
  - To save the screen it moves by a pixel every minute and turns dark while you are away (10 minutes).
- **✎ Rename** gives a profile any name. When the profile changes, by key, by app or on the page, the name shows on the
  keyboard's screen for two seconds (Settings can turn that off). It is also at the top of the page, next to the battery.
- **Shortcut lights** (Settings › Keyboard): hold Ctrl, Alt or Win and only the keys that do something in the app in front
  stay lit. They pause in full-screen games.
- **Pet** (Screen): a figure on the keyboard's screen that types along and falls asleep. Pick one, or import a picture, a GIF or
  a Codex pet (`spritesheet.webp` in `.codex\pets\<name>`).
- For these two, open-sonar counts key presses and sees Ctrl, Shift, Alt and Win, only while one of them is on. It does not
  keep, look at or send what you type.
- **Import from GG** adds the configurations SteelSeries GG has for the keyboard, without their colors.
- Quit SteelSeries GG to switch or change settings. Names and links can be edited any time.

## Updating

Download and run the newer installer from the [releases](https://github.com/aamarnath1/open-sonar/releases). If you
build open-sonar yourself: get the new source (`git pull`), then in its folder:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

This builds, quits open-sonar cleanly, installs it to `%LOCALAPPDATA%\Programs\open-sonar` and starts
it again (about 1 s without sound). Your settings stay.

## No sound? Something odd?

**Game or Chat is silent, but its slider is up?** Look at the ChatMix dial on the headset: all the way to one side, it
silences the other. It only counts for what plays on the headset itself.

**You hear someone twice, or an app ignores its preset?** The app has an output device of its own set, next to Windows'
default. Set it to Default (Discord: Settings › Voice & Video › Output Device) and join the call again. open-sonar
leaves such an app without a preset so that nothing plays twice.

1. Click **Check everything** (Settings, on the page), or run
   `& "$env:LOCALAPPDATA\Programs\open-sonar\open-sonar-cli.exe" doctor` in PowerShell. Every line
   says PASS, WARN or FAIL with the reason.
2. **Reset routing** (tray, or Settings on the page) puts every app back where it was and turns routing off.
3. If open-sonar is not running and an app is silent, run
   `%LOCALAPPDATA%\Programs\open-sonar\open-sonar-cli.exe restore-pins`. It moves apps off the silent
   EQ device. Then start open-sonar again.
4. The log is in `%LOCALAPPDATA%\open-sonar\open-sonar.log`.

5. **Report a problem** (Start menu, or Settings › Make a report) shows you everything it collected. **Send with GitHub**
   opens a page there, filled in; it is public once you press Create. **Send without an account** opens a Google form, filled in, that only the maker of
   open-sonar reads. **Copy everything** and **Save as a file** are for
   everywhere else.

## Try it

The **Try it** list (Settings) names everything that still needs a real-world check. Where it
helps, it has an On/Off switch. Tick ✓ or ✗ and add a note; open-sonar keeps your answers
(`GET /api/v1/state` → `trials`).
