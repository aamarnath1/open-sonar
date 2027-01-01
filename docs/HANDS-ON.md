# Hands-on tests: headset EQ, rapid trigger, lights

For an Arctis Nova 7 Gen 2 and an Apex Pro TKL Wireless Gen 3. The three short ones take under 10 minutes.

## Before you start

1. Quit SteelSeries GG: its icon next to the clock, **Exit**. The tests refuse to run while it is on.
2. If you set rapid trigger distances in GG and care about them, write them down. They cannot be read back.
3. Turn the headset and the keyboard on. Start with the keyboard **on its cable**.
4. Open PowerShell in the folder of the test build (Shift + right-click in the folder, **Open in Terminal**).

Each test says what it will do and starts only when you type `yes`. It quits the open-sonar app and starts it
again at the end, so your sound changes for a moment. **Ctrl+C** ends a test early and puts everything back.
Do not close the window in the middle of one.

Afterwards, copy the lines that begin with `RESULT` or `STOPPED`.

## 1. Headset EQ, reading only (1 minute)

```powershell
.\open-sonar-cli.exe test headset-backup
```

**Good:** three lines with names and frequencies that look like an EQ, and "Both readings are the same".
**If it says STOPPED:** that is an answer too. Skip part 4.

## 2. Rapid trigger (4 minutes)

```powershell
.\open-sonar-cli.exe test rapid
```

Four rounds, always the same movement: press the key all the way down and **keep your finger on it**. Let it come up
about **halfway**, never to the top, press it down again, 10 times. Let go, press Enter. During the test W and E react at
0.5 mm, so without rapid trigger they only come up near the top. The test needs actuation points set in open-sonar.

| Round | Key | Expected extra presses |
| --- | --- | --- |
| 1 | W, rapid trigger at 0.3 mm | about 10 |
| 2 | E, without it | 0 |
| 3 | W at 3.5 mm | 0 |
| 4 | W, turned off again | 0 |

Then it asks for the other link: pull the cable out, press a key, press Enter, and do the four rounds again.
If round 2 or 4 shows extra presses, the key came up to the top. Run it again and stop halfway.

## 3. Lights (2 minutes)

Plug the cable in again. The colors move fast for about a minute per link: look away if that bothers you.

```powershell
.\open-sonar-cli.exe test lights
```

Do not type meanwhile. When it asks, pull the cable out, press a key and press Enter.
**Look at the end:** are your own colors back, and does the little screen show what it did before?

## Later: 4. Headset EQ, writing (5 minutes)

Only after part 1 was good, and one after the other. Each step refuses until the one before worked.

```powershell
.\open-sonar-cli.exe test headset-write-back
```

You should hear no change. Then start some music:

```powershell
.\open-sonar-cli.exe test headset-bass 2.4ghz
```

It should sound dull with a lot of bass until you answer, and normal after that. For Bluetooth, play music on a phone that is
connected to the headset. Type `keep` when asked if you want to hear it with the PC off:

```powershell
.\open-sonar-cli.exe test headset-bass bluetooth
```

If you kept it, or if anything sounds wrong later, this puts all three EQs back:

```powershell
.\open-sonar-cli.exe test headset-restore
```

## Later: 5. Battery of moving lights (6 hours)

On the receiver, above 40%, with the PC awake, on a day you do not need the mixer: the app is off the whole time.
3 hours of still lights, then 3 hours of moving ones. Use the keyboard as you always do.

```powershell
.\open-sonar-cli.exe test light-battery
```

The keyboard tells its battery in steps of 5%, so a shorter run says little.
