# open-sonar: plan after 0.9.1

Agreed on 2026-12-31. Two releases, 15 stories, four lanes of work. Nothing here is built unless it says so.

| Release | What people get |
|---|---|
| **0.10 Keys, game sound, two outputs** | Remap keys, sound preset per game, a channel on two outputs at once, rapid trigger, walking test sound, night mode, balance and mono, a headset EQ that is proven |
| **0.11 Lights and macros** | Moving key lights, ripples, macros, a warning when an app skips the EQ, headphone corrections, outputs in order of preference, rapid tap |

## Measure first, then decide

These are guesses today. Each is measured before anything is built on it, and the numbers go into this file.

| | Guess | How it is measured | What it decides |
|---|---|---|---|
| M1 | A key hook and today's key listener work side by side, and a game sees only the new key | Test program and a separate raw key logger, with our window in front and not | How K1 is built, or whether remaps can reach games. **Measured 2026-12-31: right, except while a window of our own is in front** (below) |
| M2 | One frame of key colors takes 30-50 ms by cable and 70-100 ms by receiver | 300 frames per link: half and 95% values, retries; again with a moving screen. **Measured 2027-01-01: much faster.** Cable 3 ms (95% within 6), receiver 14 ms (95% within 18, 30 with a moving screen); nothing lost, no retries | Frame rate of L1: 30 a second fits both links |
| M3 | Moving lights cost clearly more battery than still ones | Battery level over equal times, still and moving, on the receiver | What L1 does without the cable. **No decision before this** |
| M4 | Two devices stay together by resampling up to 0.5% | Headset and TV for 2 hours: gaps, queue length, one unplugged midway. **So far (2026-12-31), without headset and TV:** see below | Whether S7 can go ahead as planned: **yes** |
| M5 | A Gen 2 headset keeps three separate equalizers | Read only, twice, GG closed. **Measured 2026-12-31 on a 22a1: right.** Three of ten bands each, both readings the same | H1 can go on. The old Onboard EQ had the wrong format and is no longer sent there |
| M6 | Rapid trigger works on the Apex Pro TKL Wireless Gen 3 | Count presses while easing a held key. **Measured 2027-01-01: on and the distance work.** Extra presses of W, receiver / cable: 10 / 12 at 0.3 mm, 0 / 1 at 3.5 mm, 4 / 1 turned off; E without it 3 / 7. Most likely the finger came up to the top in those, but it is not shown | G1 |

**M1, measured 2026-12-31** with F13 (pressed by the test) and F14 (sent instead), 200 presses per row, in a program with
a hook and a Raw Input listener like the one in `keys.rs`. The "game" is another process that logs Raw Input.

| In front | Hook and listener in our program | The game sees | The hook is called |
|---|---|---|---|
| The game | both, started in either order | F14 200 down, 200 up; no F13 | 200 of 200 |
| Our window | hook only | F14 200 down, 200 up; no F13 | 200 of 200 |
| Our window | both, in either order, also without listening in the background | F13 200 down, 200 up; **no F14** | **never** |

The hook's own part took 3 µs (half) and 13-16 µs (99 of 100) with the game in front; F13 pressed to F14 in the game 0.5-0.7 ms
(half) and 1.0-3.2 ms (99 of 100). Our own listener sees only F14, like the game.

What follows: hook and listener stay in one process. open-sonar has no window of its own in front except while the tray
menu is open, so remaps pause only then, and held keys are let go. L2 cannot learn a remapped key from `keys.rs`, only what
it became; it has to ask `remap.rs`. Not measured: a real key press (the test sends its own) and a real game.

**M4 so far.** `open-sonar-cli two-outputs <name> <name> [minutes]` plays one hum that nobody hears on two devices and counts.

| What | Gaps | Sound in hand |
|---|---|---|
| Simulated, 10 minutes, clocks 600 ppm apart, one 200 ms later | 0 | They stay 200 ms apart, within 10 ms |
| Silent device and a monitor (HDMI), 12 minutes, with builds and tests running | 1, in the first minute | 33-43 and 26-39 ms, steady after 2 minutes |
| Realtek digital and another monitor, 1 minute | 0 | 30-40 ms |
| One of two closed, opened again and replaced by one that does not exist, 4 times | 0 on the other | |
| Headset and TV, 2 hours, on a PC in use, nothing unplugged | 2 on the headset, 3 on the TV. One hit both at once, and in another minute both had 370 ms to catch up: the PC was late, not their clocks | 25-46 and 24-50 ms otherwise, no drift |
| **The same with one unplugged** | **to do, by hand** | |

## Every story is done when

- It does what its acceptance list says, shown by a test or a measurement, and then tried by hand on the real gear.
- It is **off until turned on**, and turning it off puts back exactly what was there.
- Old settings files still load. The page, API.md, the user guide and the roadmap say what it does and what it cannot do.
- All tests and the installer check pass. With the feature off, CPU and memory are the same as in 0.9.1.
- What only works on tried devices is marked "untested" everywhere else.

---

## Keys

### K1. Remap a key (0.10)
*As a player I want a key to act as another key, so that my keyboard fits the game.*

**Does:** in My gear, click a key and choose what it becomes: another key, a combination such as Ctrl+C, a media key, or nothing. Saved in the keyboard profile, so it switches with the game. Works with any keyboard, while open-sonar runs.

**How:** a new `src/remap.rs` with a low-level keyboard hook on its own thread. The hook only looks up a table; a second thread sends the keys.

**Accept when**
- [ ] A mapped to B gives exactly one B down and one B up, and no A, in Notepad and in a raw key logger. *Raw key logger: yes, with F13 and F14. In the running app, right Ctrl to F14: 200 of 200, none stuck, right Ctrl never seen, 0.7 ms (half) and 1.2 ms (99 of 100). Notepad: by hand.*
- [x] 1,000 presses with profile switches while keys are held leave no key stuck. *1,000 down, 1,000 up in the logger.*
- [x] Quitting, pausing or killing open-sonar gives every key back at once. *Pause and quit 1-3 ms; after a kill, the watchdog's release 2-12 ms.*
- [ ] The hook answers within 1 ms in 99 of 100 presses. It comes back by itself after sleep. *Answers in 0.03 ms (99 of 100), slowest 0.1 ms. A hook that was taken away is back within 5 s. Real sleep: by hand.*
- [ ] The page says so when the app in front runs as administrator, where Windows blocks remaps. *Built, and it knows such programs; seen with a real one: by hand.*
- [ ] It works with German and US layouts. *Keys go by their place, not their letter. Typed on a German layout: by hand.*

**Cannot:** Win+L, Ctrl+Alt+Del, password screens, the SteelSeries key, AltGr (at first). Some games ignore or dislike keys sent by software. Windows does not tell which keyboard a key is on, so a remap counts on all of them. It is kept in a SteelSeries keyboard's profile, so without such a keyboard there is no place for it yet; combinations (K2) work without one.

**First:** M1.

### K2. Keys that do something (0.10)
**Does:** a key or combination can also open an app or file, run a Windows shortcut, switch the keyboard profile, or do an open-sonar action: mute mic, channel volume, ChatMix, master, next output, next preset.

**Accept when**
- [ ] Each kind works from a normal app and from a full-screen game.
- [x] An app that no longer exists shows a message and does nothing else.
- [x] Two uses of the same key are refused with a reason. Today's hotkeys keep working. *Also on a remapped key: with Ctrl+Alt held it stays itself.*

### K3. Macros (0.11)
**Does:** record keys with their timing, edit the delays, or type a text. Play once, a number of times, or while held.

**Where they run** is the user's choice, in Settings, with a plain line about each:

| Choice | |
|---|---|
| Off | How it starts |
| Everywhere except when a game or video fills the screen | Suggested when the first macro is made; the safest one that is on |
| Only in apps you pick | |
| Everywhere | With a warning that online games may ban for it |

**Accept when**
- [ ] A recorded combination plays back with each delay within 5 ms of what the page shows.
- [ ] Ctrl+Alt+Esc stops every macro at once and releases all keys.
- [ ] Each of the four choices does exactly what it says, tried in a normal app, a full-screen game, a borderless game, and after switching between them while a macro plays.
- [ ] When a macro may no longer run because another app came to the front, it stops and releases its keys.
- [ ] Recording shows a clear sign, skips password fields where Windows marks them, and keeps nothing until you save.
- [ ] Before the first macro, one plain warning: many online games ban macros, and that is the player's risk.

**Cannot:** promise that a game does not ban: even "except full screen" only means that open-sonar sends nothing there. It cannot hide from anti-cheat either. Windows marks keys sent by software, and open-sonar will not try to avoid that.

## Key feel

### G1. Rapid trigger (0.10, written, off not fully shown)
**Does:** a key resets as soon as you ease up by a set distance, not at a fixed point.

**Accept when** (cable and receiver)
- [x] With both keys reacting at 0.5 mm: W at 0.3 mm gives about 10 extra presses when bottomed out and eased up halfway 10 times.
- [x] At 3.5 mm the same movement gives at most 1.
- [ ] E without it gives none.
- [ ] Off gives none again. It survives sleep and unplugging. A profile without it turns it off.

**Needs you:** five minutes at the keyboard. The old distances cannot be read back from the keyboard, so note GG's value first if you care about it.

### G2. Rapid tap (0.11)
**Does:** of two opposite keys, the last one pressed wins. On or off only: which pairs the keyboard uses is not documented for this model.

**Accept when**
- [ ] Holding A and pressing D releases A, both ways round, on cable and receiver.
- [ ] It turns off by itself while Counter-Strike 2 is in front, because Valve kicks for it.
- [ ] No command is sent that is not documented for this model.

## Lights

### L1. Moving key lights (0.11, after M2 and M3)
**Does:** the colors under the keys move (not the little screen): wave, breathe, color shift and rainbow, with speed, direction and your own colors. Part of the keyboard profile.

**How:** a new `src/effects.rs` that draws frames and keeps one open link to the keyboard. Order of importance: key feel, shortcut lights, screen, effect.

**Accept when**
- [ ] Smooth for 10 minutes: 95 of 100 frames arrive within 1.5 times the planned interval, without errors.
- [ ] Under 1% CPU. Screen pictures, pets and shortcut lights keep working; a changed key depth arrives within 1 s.
- [ ] Stopping brings back the exact static colors.
- [ ] No frames while GG runs, the keyboard sleeps or the PC is locked.
- [ ] What it does without the cable follows from M3 and can be changed in Settings. Its use of the battery is shown.

### L2. Ripples and key fade (0.11, after L1)
**Does:** lights spread from the key you press, or a pressed key fades out.

**Accept when**
- [ ] It starts within 100 ms of the press and stays right while typing fast.
- [ ] Which key was pressed stays in memory for about a second, and is never saved, logged or sent. The guide says so.

## Sound

### S1. A preset per game (0.10)
**Does:** in an app's line, choose a preset for that app. It applies to that app's sound whenever it plays, whether or not it is in front. Two apps in one channel can sound different.

**Order:** the app's preset, then the one for the device, then the channel's.

**Accept when**
- [x] Two apps in one channel measure as two different curves.
- [x] Alt+Tab changes nothing. Changing a preset does not click.
- [x] The editor always names what it changes: the channel's sound or this app's.
- [x] Deleting a preset or moving the app to another channel falls back to the channel's.
- [ ] A game started by a launcher gets its own preset, also while the launcher plays. *(Measured: the game can be
  captured alone, a launcher only together with its game. So the launcher plays without a preset meanwhile. To try with a real launcher.)*

**Cannot:** an app that already plays may switch only when it opens its sound again.

### S2. Night mode (0.10)
**Does:** brings quiet sounds up and loud ones down right away, for late hours. One switch and a strength. Replaces Smart volume while it is on.

**Accept when**
- [x] A test with quiet and loud parts 30 dB apart ends within 12 dB at full strength.
- [x] Silence and hiss are not raised. Editing the EQ meanwhile makes no jump in loudness.

**Cannot:** a loud game does not turn music down; each app is handled by itself.

### S3. Balance and mono (0.10)
**Does:** left/right balance per channel, and mono for people who hear with one ear.

**Accept when**
- [x] Balance only makes a side quieter, never louder. The middle changes nothing.
- [x] Mono is the same in both ears and turns spatial audio off for that channel, and the page says so.

### S4. Walking test sound (0.10)
**Does:** footsteps that walk around you, played through the channel's real settings, with a dot on the map.

**Accept when**
- [x] The dot and the sound agree. You hear a slider's change while it walks.
- [x] It follows the channel's volume, mute and device, and stops when you leave the page.
- [x] In stereo mode it walks only from left to right, and the page says why.

### S5. Tell when an app skips the EQ (0.11)
**Does:** a small mark on the app with the likely reason and what to do.

**Accept when**
- [ ] Shown once and within 3 s for: an output device of its own, sound that cannot be captured, a device used by one app alone.
- [ ] Never while an app is muted, paused or changing devices.
- [ ] Such an app goes back to its real device. It is never left silent.

**Cannot:** programs with their own driver (ASIO) are invisible to Windows' mixer; the page can only say that no sound was seen.

### S6. Outputs in order (0.11)
**Does:** instead of one spare device, a list you drag into order. The first that is there is used.

**Accept when**
- [ ] Turning devices off and on follows the list down and back up, without silence for more than 1 s.
- [ ] Today's spare device becomes the second entry. The API field keeps working.

### S7. Two outputs at once (0.10, after M4)
**Does:** a channel plays on two devices, for example headset and TV, each with its own volume, mute and delay.

**Accept when**
- [ ] No gap that can be heard in 2 hours on headset and TV. *(5 short ones counted, see M4; whether they can be heard is open.)*
- [ ] Unplugging one does not interrupt the other. Master moves both. *(Both measured, but no plug was pulled yet.)*
- [ ] A delay slider (0-500 ms) lines them up by ear.

**Cannot:** know how late a TV is. In one room you hear an echo until you set the delay.

### S8. Headphone corrections (0.11)
**Does:** load a correction file in AutoEq's format for a headphone. It belongs to the device, so it is off on the TV. Your preset comes on top.

**Accept when**
- [ ] Our curve is within 0.5 dB of the one AutoEq publishes for the same file.
- [ ] Correction and preset together do not clip before the boost.
- [ ] Broken files are refused with a reason.

**License:** AutoEq's program is free to use, but it grants no license for the measured results. So open-sonar ships none. You load a file, or click to fetch one from AutoEq's own page with its source shown.

## Headset

### H1. An EQ that stays in the headset (0.10: prove it; then finish it)
**Problem found:** open-sonar already has an "Onboard EQ" for the Nova 7. Two other projects describe a different format for the Gen 2 headset, with separate memory for 2.4 GHz, Bluetooth and mic. Ours was never confirmed and **may do nothing** on it.

**Does:** copy a preset into the headset, separately for 2.4 GHz, Bluetooth and mic. The Bluetooth one works on a phone with the PC off.

**Steps, each only when the one before is proven**
1. Mark today's Onboard EQ as untested.
2. Only read all three, twice, and keep a backup. Stop if the answers differ or make no sense.
3. Write the headset's own values back and compare. **Done 2027-01-01.**
4. Write a strong bass curve, listen, put the old one back. The same for Bluetooth with a phone. **Both heard 2027-01-01.** Open: whether it stays after turning the headset off.

**Accept when**
- [x] What is read back equals what was written, and one memory does not change another (checked at every write).
- [ ] You hear it on a phone with the PC off. The backup can be put back.
- [x] The new format goes only to Gen 2 headsets that are known.
- [x] A warning shows when the headset's EQ and the PC's both run.

**Cannot:** smart volume, spatial audio and noise cancelling stay on the PC.

---

## Working at the same time

Most stories touch the same few files, so "all at once" would mean days of untangling. Four lanes do not get in each other's way:

| Lane | Files of its own | 0.10 | 0.11 |
|---|---|---|---|
| **Keys** | `remap.rs` (new), `keys.rs`, `hotkeys.rs` | M1, K1, K2 | K3, L2 |
| **Sound** | `engine.rs`, `pipe.rs`, `dsp.rs` | S1, M4, S7, S3, S4, S2 | S5, S8, S6 |
| **Headset and key feel** | `headset.rs`, `gear.rs` | M5, H1, M6, G1, M2, M3 | G2 |
| **Lights** | `effects.rs` (new) | | L1 |

Keys, sound and headset run together for 0.10. In the files that all share (`config.rs`, `server.rs`, `ui/index.html`, `docs/API.md`) a lane adds its own block next to what belongs to it, keeps its logic in its own file, and does not tidy up around it.

**Rules**
- Each lane has its own branch and folder. Inside a lane, one story at a time.
- Stories join a shared `next` branch when their tests pass. Test builds come from there, so several can be tried at once.
- `main` gets one pull request per release, and the maintainer approves it.
- L2 waits for K1, since both read key presses.

**By hand:** some things need the real gear and a pair of ears. They are collected into short sessions:

| Session | What is tried |
|---|---|
| 1 | Rapid trigger (5 minutes), light frame timing, headset EQ: reading only, two outputs running for 2 hours |
| 2 | Remap in a game you play, preset per game, walking sound, headset EQ on a phone |
| 3 | Moving lights, macros, rapid tap |

## Where it can go wrong

| Risk | What we do |
|---|---|
| A game bans for remaps or macros | Off at first, four clear choices, a plain warning, no hiding |
| A wrong command harms a device | Only documented commands, read before write, backup first, no firmware |
| A key stays stuck | The release always follows the press that was sent; quitting releases all |
| Lights drain the battery | Measured before release; slower or paused without the cable |
| A new sound path breaks today's | Every new effect is skipped completely when off |

## Sources

- Hooks and their limits: [Microsoft](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc), [PowerToys Keyboard Manager](https://learn.microsoft.com/en-us/windows/powertoys/keyboard-manager)
- Counter-Strike 2 and automated input: [report of the 2024 update](https://www.dust2.us/news/51933/cs2-8-19-update-null-binds-snap-tap-and-jump-binds-banned-in-latest-update)
- Rapid trigger and rapid tap commands: [steelmc](https://github.com/milescoviello/steelmc)
- Headset EQ format: [Linux-Arctis-Manager](https://github.com/elegos/Linux-Arctis-Manager/blob/develop/daemon/device-configs/base_arctis_nova_7_gen2.yaml), [Arctis-Sound-Manager](https://github.com/loteran/Arctis-Sound-Manager/issues/146)
- Corrections and their license: [AutoEq wiki](https://github.com/jaakkopasanen/AutoEq/wiki)
