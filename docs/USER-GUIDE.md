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

Hotkeys, notifications, the channel for new apps and the checks are on the **Settings** page.

## EQ and sound profiles

- Pick a **Sound** in a channel; **Edit EQ** opens its sliders. Move any of them: a ready-made sound stays as it is, and
  your change becomes a sound of your own, "Music (mine)", which you can rename.
- Sounds can be turned off for all channels: Settings › **Sound presets (EQ)**. While they are on, the
  apps play through open-sonar, which adds about 40-50 ms. Apps join the next time they start playing.
- **Always use this sound on** (More options) remembers the sound for the device the channel is on now. Example:
  Media gets a "TV" sound on the TV and "Flat" on the headset, and it switches by itself.
- **Virtual 7.1** (Settings) is for Game. In Windows: Sound settings › More sound settings ›
  Playback › Steam Streaming Speakers › Configure › 7.1 Surround. Then turn on "Surround sound for games"
  and the sound presets, and restart the game.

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
- **Notifications**: battery low, headset off/on, a device missing (and where the sound went),
  and back again.
- **Ducking**: lowers Media (and Game if you want) while someone talks in Chat.
- **Keep Windows' default devices on the channels**: system sounds and calls follow Game and Chat.
  The default mic follows Mic (CABLE Output while processing is on).

## Headset (Arctis Nova 7)

**My gear > Arctis Nova 7** has three groups: the microphone (volume, sidetone, light, mute button), sound
(limiter, onboard EQ), and power and Bluetooth (auto-off, Bluetooth on at start, PC sound during phone
calls). It says when the Mic channel uses another microphone, and can switch it to the headset's.
**Voice sound and noise reduction** opens the Mic channel's sound profile in the mixer.
**Onboard EQ** writes one of your profiles into the headset itself; **Flat** resets it. open-sonar
remembers these and sends them again whenever the headset turns on. They can't be changed while
SteelSeries GG is running.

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

1. Click **Check everything** (Settings, on the page), or run
   `& "$env:LOCALAPPDATA\Programs\open-sonar\open-sonar-cli.exe" doctor` in PowerShell. Every line
   says PASS, WARN or FAIL with the reason.
2. **Reset routing** (tray, or Settings on the page) puts every app back where it was and turns routing off.
3. If open-sonar is not running and an app is silent, run
   `%LOCALAPPDATA%\Programs\open-sonar\open-sonar-cli.exe restore-pins`. It moves apps off the silent
   EQ device. Then start open-sonar again.
4. The log is in `%LOCALAPPDATA%\open-sonar\open-sonar.log`.

## Try it

The **Try it** list (Settings) names everything that still needs a real-world check. Where it
helps, it has an On/Off switch. Tick ✓ or ✗ and add a note; open-sonar keeps your answers
(`GET /api/v1/state` → `trials`).
