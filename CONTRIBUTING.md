# Helping with open-sonar

Only a few SteelSeries devices have been tried so far, so the most useful thing you can bring is a
device we do not have. You do not need to write code for that.

## Report your device

1. Install open-sonar (see the README) and plug the device in.
2. Run this in PowerShell. It only reads:

   ```powershell
   & "$env:LOCALAPPDATA\Programs\open-sonar\open-sonar-cli.exe" gear
   ```
3. Open a new issue, choose **Device report**, and paste the result. Say what works and what does not.

## Add or fix a device

[docs/GEAR.md](docs/GEAR.md) explains how the devices talk and how to add one. A keyboard of a known family
often needs a single line in `BOARDS` in `src/gear.rs`.

**Do not send a device commands you have not seen documented or captured, and do not try numbers to see
what answers.** Some commands erase or flash firmware. Pull requests that do this are not merged.

## Send a pull request

1. For anything bigger than a fix, open an issue first, so nobody does work that will not be merged.
2. Fork the repository, make a branch, and keep the pull request to one thing.
3. Run `cargo test`. It needs no audio devices or SteelSeries gear.
4. Commit messages name nobody but the author: no `Co-Authored-By`, `Signed-off-by` or "Generated with" lines. The
   checks refuse them. `git config core.hooksPath .githooks` tells you before you push.
5. Say in the pull request which device and firmware you tried it on. "Not tried on a device" is fine if you
   say so.

The maintainer reviews and merges every pull request. Contributions are under the [MIT license](LICENSE).

## Good to know

- Small and light is a goal: one exe of a few MB, no framework, no new dependency without a good reason.
- Windows only. [docs/DESIGN.md](docs/DESIGN.md) says how it works and why.
- Protocol facts may come from other projects, with a link. Copy code only if its license allows it (MIT and
  similar; not GPL), and name it in [THIRD-PARTY.md](THIRD-PARTY.md).
- No files from SteelSeries GG in the repository, and nothing decrypted or taken out of it.
