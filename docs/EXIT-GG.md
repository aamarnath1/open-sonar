# Moving from SteelSeries GG / Sonar to open-sonar

Do these steps yourself, one at a time. Each one can be undone (see "Going back").
Nothing here is done automatically.

## Before you start

- open-sonar is running (tray icon) and **Routing on** is ticked.
- Every app you care about appears in the mixer's app list with a channel.
- You have used it like this for a few days with Sonar still installed.

## Step 1: point the channels at the headset instead of Sonar

In the mixer page, click **Move channels off Sonar** in the banner at the top. It moves every
channel that is on a "Sonar - …" device to the **Arctis Nova 7** (Mic to the Nova 7 mic) and
asks before doing it. Or change each channel's device dropdown by hand. Either way GG and
Windows' default devices are left alone.
Apps move to the new device the next time they start playing; restart Discord and your game to be
sure.

From now on the ChatMix dial is handled by open-sonar (it scales Game against Chat).

Turn **EQ on** (top of the mixer page) to keep your sound profiles. Apps then play through
open-sonar, which adds about 40-50 ms of delay.

With EQ on and Mic set to the Nova 7 mic, open-sonar also runs your mic profile (noise
cancelling, gate, EQ) through VB-Cable. In Discord, leave the input device on "Default", or pick
"CABLE Output (VB-Audio Virtual Cable)".

Check: music, game and Discord all play in the headset, the Game, Chat and Media sliders work, and
the ChatMix dial works.

## Step 2: turn Sonar off in GG (keep GG installed)

In GG, open Sonar and switch it off. GG then removes Sonar's virtual devices.

Check: same as step 1, plus your Windows default output is the Arctis Nova 7.

## Step 3 (optional): quit GG for a day

Right-click GG in the tray and choose Exit. You lose GG's headset settings (sidetone, mic LED,
onboard EQ) until open-sonar has them, but the headset keeps the last values it was given.

## Step 4 (optional): uninstall GG

Only after a week with no problems. Use Windows Settings > Apps > SteelSeries GG > Uninstall.

## Step 5: let open-sonar manage the headset settings

Do this only once GG is no longer running (step 3 or 4). While GG is installed, open-sonar only
reads these settings. Afterwards it can set them itself:
- sidetone
- mic volume
- auto-off timer
- mic light brightness
- volume limiter
- onboard EQ (untested, see below)

Built: My gear › headset (or `PUT /api/v1/headset/settings`).
open-sonar saves what you set and sends it again each time the headset comes on.

Onboard EQ can be written, but that is untested: nobody has confirmed it on a headset, and a Nova 7 Gen 2
is left out because it stores its EQ in another way. If you use the EQ that is stored in the headset, set it in GG before you quit GG.

## What you lose without Sonar (for now)

- Spatial audio / virtual surround (only a simple virtual 7.1 for Game)
- Echo cancelling on the mic (impact-noise reduction is covered)

Covered by open-sonar: per-channel EQ (sound profiles, with EQ on), and mic noise cancelling
(RNNoise through VB-Cable, in place of ClearCast).

## Going back

1. In GG, turn Sonar back on (reinstall GG if you uninstalled it).
2. In open-sonar, click **Reset routing**. Every app goes back to where it was before open-sonar
   moved it, and open-sonar turns read-only.
3. Optional: quit open-sonar from the tray and untick "Start with Windows".
