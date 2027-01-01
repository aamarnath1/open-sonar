//! Hands-on tests: `open-sonar-cli test <name>`. They send to a real keyboard or headset, so each one says
//! first what it does and waits for a yes. They refuse while SteelSeries GG runs. The open-sonar app
//! also talks to these devices, and a keyboard drops one of two commands that meet: so the app is quit for the
//! test and started again at the end, also when the test fails. docs/HANDS-ON.md walks through them.

use crate::gear::TestKeyboard;
use crate::headset::Headset;
use crate::headset_eq::{self, Backup, Curve, SLOTS};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, CTRL_BREAK_EVENT, CTRL_C_EVENT, FlushConsoleInputBuffer, GetStdHandle, STD_INPUT_HANDLE, SetConsoleCtrlHandler};
use windows::Win32::UI::Input::{GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW, WINDOW_STYLE, WM_INPUT};
use windows_core::w;

type Done = Result<(), String>;

const USAGE: &str = "Hands-on tests. Each one says what it does and waits for your yes.
  test headset-backup            read the headset's three EQs twice and keep a backup (changes nothing)
  test headset-write-back        write the headset's own values back and compare
  test headset-bass 2.4ghz       a strong curve to listen to, then the old one back
  test headset-bass bluetooth    the same for Bluetooth
  test headset-restore           put the backup back
  test rapid                     rapid trigger: counts presses of W and E
  test lights                    how long one picture of key colors takes, 300 times
  test light-battery [hours]     battery use of still and moving lights, 3 hours each";

pub fn run(args: &[String]) -> i32 {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS); // to be told about Ctrl+C
        let _ = SetConsoleCtrlHandler(Some(stop), true);
    }
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["headset-backup"] => headset_backup(),
        ["headset-write-back"] => headset_write_back(),
        ["headset-bass", "2.4ghz"] => headset_bass(0),
        ["headset-bass", "bluetooth"] => headset_bass(1),
        ["headset-restore"] => headset_restore(),
        ["rapid"] => rapid(),
        ["lights"] => lights(),
        ["light-battery"] => light_battery(3.0),
        ["light-battery", hours] => match hours.parse() {
            Ok(h) if (0.5..=12.0).contains(&h) => light_battery(h),
            _ => Err("hours must be 0.5-12".into()),
        },
        _ => {
            println!("{USAGE}");
            return 2;
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            println!("\nSTOPPED: {e}");
            1
        }
    }
}

// ---- Around every test ----

/// Ctrl+C, or the window was closed: the test ends and puts everything back.
static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn stop(event: u32) -> BOOL {
    STOP.store(true, SeqCst);
    if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
        std::thread::sleep(Duration::from_millis(4800)); // Windows ends the program when this returns
    }
    true.into()
}

fn stopped() -> Done {
    if STOP.load(SeqCst) { Err("ended by you".into()) } else { Ok(()) }
}

fn ask(question: &str) -> String {
    print!("{question} ");
    let _ = std::io::stdout().flush();
    // On a thread of its own: reading the console does not end with Ctrl+C.
    let (tx, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let _ = tx.send(line.trim().to_lowercase());
    });
    while !STOP.load(SeqCst) {
        match answer.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => return line,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    String::new()
}

/// The open-sonar app that was quit for a test. Dropping this starts it again.
struct App(Option<PathBuf>);

impl Drop for App {
    fn drop(&mut self) {
        if let Some(exe) = self.0.take() {
            println!("Starting the open-sonar app again.");
            crate::tray::open_mixer(&exe.to_string_lossy()); // through the shell: it gets nothing of this console
        }
    }
}

/// Say what will happen, ask, and have the devices to ourselves until the result is dropped.
fn begin(what: &str) -> Result<App, String> {
    println!("{what}\n");
    if crate::headset::gg_running() {
        return Err("SteelSeries GG is running. Quit it (its icon next to the clock, Exit) and start this test again. Nothing was sent.".into());
    }
    let me = std::process::id();
    let mut apps: Vec<String> = crate::audio::process_pids("open-sonar.exe").into_iter().filter(|p| *p != me).map(|p| crate::audio::exe_path(p).unwrap_or_default()).collect();
    apps.sort();
    apps.dedup();
    if apps.len() > 1 || apps.iter().any(String::is_empty) {
        return Err(format!("more than one open-sonar is running, or one that cannot be read: {apps:?}. Quit all but one. Nothing was sent."));
    }
    if !apps.is_empty() {
        println!("The open-sonar app is quit for this test, because it talks to the same devices, and started again");
        println!("at the end. Until then you hear your apps without presets and without the mixer.");
    }
    println!("Ctrl+C ends the test early and puts everything back.");
    let yes = ask("Type yes to start:") == "yes";
    stopped()?;
    if !yes {
        return Err("you did not say yes. Nothing was sent.".into());
    }
    let app = App(apps.pop().map(PathBuf::from));
    if app.0.is_some() && !crate::quit(false) {
        return Err("the open-sonar app did not quit. Nothing was sent.".into());
    }
    Ok(app)
}

// ---- Headset EQ (M5, H1) ----

fn backup_file() -> PathBuf {
    crate::config::dir("APPDATA").join("headset-eq-backup.json")
}

fn headset() -> Result<Headset, String> {
    let h = Headset::open().ok_or("no Arctis Nova 7 dongle found")?;
    h.status().ok().filter(|s| s.connected).ok_or("the headset is off: turn it on")?;
    Ok(h)
}

fn headset_backup() -> Done {
    let _app = begin("HEADSET, READ ONLY. Asks the headset twice for the EQ it stores for 2.4 GHz, Bluetooth and the mic,\nand keeps the answers as a backup. Changes nothing in the headset.")?;
    let now = headset_eq::read_twice(&headset()?)?;
    for (slot, c) in SLOTS.iter().zip(now.curves()?) {
        println!("{slot}: {}", c.show());
    }
    let file = backup_file();
    if file.exists() {
        let same = Backup::load(&file)?.curves()? == now.curves()?;
        println!("\nThere is a backup already, and it is kept. The headset holds {}.", if same { "the same" } else { "something ELSE now" });
    } else {
        now.save(&file)?;
        println!("\nBoth readings are the same. Backup: {}", file.display());
    }
    println!("RESULT M5: this headset keeps three equalizers and they can be read.");
    Ok(())
}

fn headset_write_back() -> Done {
    let mut b = Backup::load(&backup_file())?;
    let _app = begin("HEADSET, WRITES. Writes the values of your backup, which the headset holds already, to each of its three\nEQs and reads them again. You should hear no change.")?;
    headset_eq::write_back(&headset()?, &b)?;
    b.written_back = true;
    b.save(&backup_file())?;
    println!("RESULT H1 step 3: written back, and all three read the same as before. Next: headset-bass 2.4ghz.");
    Ok(())
}

fn headset_bass(slot: u8) -> Done {
    let mut b = Backup::load(&backup_file())?;
    println!("The curve: {}", Curve::strong_bass().show());
    let _app = begin(&format!("HEADSET, WRITES. Gives the {} EQ much bass and little else, lets you listen, and puts the old one back.\nStart some music first{}.", SLOTS[slot as usize], if slot == 1 { ", on a phone that is connected to the headset by Bluetooth" } else { "" }))?;
    let (mut heard, mut kept) = (false, false);
    headset_eq::strong_curve(&headset()?, &b, slot, || {
        println!("It is in the headset, and the other two EQs did not change.");
        heard = ask("Does the music sound dull, with a lot of bass? (yes/no)") == "yes";
        if slot == 1 && heard && !STOP.load(SeqCst) {
            kept = ask("To try it with the PC off, type keep. Otherwise press Enter to put the old EQ back:") == "keep";
        }
        !kept
    })?;
    println!("{}", if kept { "The curve STAYS in the headset. Put the old one back later with headset-restore." } else { "The old EQ is back." });
    println!("RESULT H1 step 4, {}: stored and read back; heard: {}.", SLOTS[slot as usize], if heard { "yes" } else { "NO" });
    if slot == 0 && heard {
        b.heard = true;
        b.save(&backup_file())?;
    }
    Ok(())
}

fn headset_restore() -> Done {
    let b = Backup::load(&backup_file())?;
    let _app = begin("HEADSET, WRITES. Puts all three EQs of your backup back into the headset and reads them again.")?;
    headset_eq::restore(&headset()?, &b)?;
    println!("The headset holds your backup again.");
    Ok(())
}

// ---- Keyboard ----

/// Wait for the keyboard, if `radio` is given on that link.
fn keyboard(radio: Option<bool>) -> Result<TestKeyboard, String> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(k) = TestKeyboard::open().filter(|k| radio.is_none_or(|r| r == k.radio())) {
            return Ok(k);
        }
        stopped()?;
        if Instant::now() > until {
            return Err("no Apex Pro TKL Wireless Gen 3 answers (off, asleep, or another model)".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn link(radio: bool) -> &'static str {
    if radio { "receiver" } else { "cable" }
}

/// `test` on the link the keyboard is on, then on the other one if the user wants.
fn on_both_links(test: impl Fn(&TestKeyboard) -> Done) -> Done {
    let k = keyboard(None)?;
    println!("\n{} on the {}", k.name, link(k.radio()));
    test(&k)?;
    let other = !k.radio();
    drop(k);
    let how = if other { "pull the cable out of the keyboard" } else { "connect the keyboard with its cable" };
    if ask(&format!("\nFor the {}: {how}, press a key on it, then press Enter. Or type skip:", link(other))) == "skip" {
        return Ok(());
    }
    stopped()?;
    let k = keyboard(Some(other))?;
    println!("\n{} on the {}", k.name, link(other));
    test(&k)
}

/// Put something back even if the keyboard went to its other link or fell asleep meanwhile.
fn put_back(what: &str, k: &TestKeyboard, send: impl Fn(&TestKeyboard) -> Done) -> Done {
    let mut last = send(k);
    let until = Instant::now() + Duration::from_secs(20);
    while last.is_err() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(500));
        last = TestKeyboard::open().map_or(last, |k| send(&k));
    }
    match &last {
        Ok(()) => println!("{what}: as before."),
        Err(e) => println!("{what}: NOT put back ({e}). Press a key on the keyboard and run the test again, or unplug it and plug it in."),
    }
    last
}

/// What open-sonar's settings say for this keyboard.
fn profile(k: &TestKeyboard) -> crate::config::GearProfile {
    crate::config::Config::load().unwrap_or_default().gear.get(&k.name).map(|c| c.in_use("").clone()).unwrap_or_default()
}

// ---- Rapid trigger (M6, G1) ----

/// Scan code and USB key code: the places of W and E on a US keyboard.
const W: (u16, u8) = (0x11, 0x1a);
const E: (u16, u8) = (0x12, 0x08);
const ENTER: u16 = 0x1c;

fn rapid() -> Done {
    let _app = begin("KEYBOARD, RAPID TRIGGER. Turns it on for W only, counts how often Windows sees W and E go down, and turns it off\nagain (or back to what your keyboard profile says). Meanwhile W and E react at 0.5 mm, so that without rapid trigger\nthey only come up near the top. Counts only W, E and Enter; nothing is saved.\nThe distances the keyboard has stored now cannot be read: if you set some in GG and care about them, note them first.")?;
    println!("\nThe movement is the same each time: press the key all the way down and KEEP your finger on it. Let it come up");
    println!("about HALFWAY, never to the top, and press it to the bottom again, 10 times. Let go, then press Enter.");
    on_both_links(|k| {
        let own = profile(k);
        let (rapid, Some(actuation)) = (own.rapid.unwrap_or_default(), own.actuation) else {
            return Err("this needs actuation points set in open-sonar (My gear, your keyboard), to put them back afterwards".into());
        };
        let mut shallow = actuation.clone();
        shallow.extend([(W.1, 5), (E.1, 5)]);
        let done = k.actuation(&shallow).and_then(|()| rapid_rounds(k));
        let back = put_back("Rapid trigger", k, |k| k.rapid(&rapid));
        done.and(put_back("Actuation", k, |k| k.actuation(&actuation))).and(back)
    })
}

fn rapid_rounds(k: &TestKeyboard) -> Done {
    let rounds = [("W at 0.3 mm", "W", W, Some(3), true), ("E, without rapid trigger", "E", E, Some(3), false), ("W at 3.5 mm", "W", W, Some(35), false), ("W with rapid trigger off", "W", W, None, false)];
    let mut good = 0;
    for (title, name, key, w, many) in rounds {
        k.rapid(&w.map(|mm| (W.1, mm)).into_iter().collect::<BTreeMap<_, _>>())?;
        println!("\n{title}: now do it with {name}, then press Enter.");
        let (downs, ups) = presses(&listen(Duration::from_secs(90))?, key.0);
        let extra = downs.saturating_sub(1);
        let ok = downs > 0 && if many { (7..=13).contains(&extra) } else { extra == 0 };
        good += ok as u32;
        println!("RESULT M6 {}, {title}: {downs} down, {ups} up, so {extra} extra. Expected {}: {}", link(k.radio()), if many { "about 10" } else { "0" }, if ok { "OK" } else { "NOT AS EXPECTED" });
    }
    println!("\nRESULT M6 {}: {good} of 4 as expected.{}", link(k.radio()), if good < 4 { " If a round without rapid trigger has extra presses, the key came up to the top: try again and stop halfway." } else { "" });
    Ok(())
}

/// How often a key went down and up. Windows repeats a held key, which does not count.
fn presses(events: &[(u16, bool)], key: u16) -> (u32, u32) {
    let (mut downs, mut ups, mut held) = (0, 0, false);
    for &(_, up) in events.iter().filter(|e| e.0 == key) {
        match (held, up) {
            (false, false) => downs += 1,
            (true, true) => ups += 1,
            _ => {}
        }
        held = !up;
    }
    (downs, ups)
}

/// Key events (scan code, went up) of W and E, until Enter is pressed.
fn listen(longest: Duration) -> Result<Vec<(u16, bool)>, String> {
    let register = |flags, target| unsafe { RegisterRawInputDevices(&[RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: flags, hwndTarget: target }], size_of::<RAWINPUTDEVICE>() as u32) };
    let window = unsafe { CreateWindowExW(Default::default(), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, HWND_MESSAGE, None, None, None) }.map_err(|e| e.to_string())?;
    register(RIDEV_INPUTSINK, window).map_err(|e| format!("Windows does not tell about key presses: {e}"))?;
    let (mut events, until) = (Vec::new(), Instant::now() + longest);
    let mut enter = false;
    while !enter && Instant::now() < until && !STOP.load(SeqCst) {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_INPUT {
                let (mut raw, mut size) = (RAWINPUT::default(), size_of::<RAWINPUT>() as u32);
                let n = unsafe { GetRawInputData(HRAWINPUT(msg.lParam.0 as _), RID_INPUT, Some(&mut raw as *mut _ as _), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
                if n != u32::MAX && n > 0 && raw.header.dwType == RIM_TYPEKEYBOARD.0 {
                    let key = unsafe { raw.data.keyboard };
                    match (key.MakeCode, key.Flags & 1 != 0) {
                        (c, up) if c == W.0 || c == E.0 => events.push((c, up)),
                        (ENTER, false) => enter = true,
                        _ => {}
                    }
                }
            }
            unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = register(RIDEV_REMOVE, HWND::default());
    unsafe {
        let _ = DestroyWindow(window);
        std::thread::sleep(Duration::from_millis(100));
        let _ = FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE).unwrap_or_default()); // not as the answer to the next question
    }
    stopped()?;
    enter.then_some(events).ok_or_else(|| "no Enter for 90 seconds".into())
}

// ---- Lights (M2, M3) ----

const FRAMES: usize = 300;

fn lights() -> Done {
    let _app = begin("KEYBOARD, LIGHTS. Sends 300 moving rainbows to the keys as fast as the keyboard takes them, twice: with its screen\nstill, and while a small animation plays on it. Then the colors of your profile come back. About a minute per link.\nThe colors move fast: look away if that bothers you.")?;
    on_both_links(|k| {
        let own = profile(k).light;
        let done = measure(k, false).and_then(|()| measure(k, true));
        done.and(put_back("Colors", k, |k| k.colors(own.as_ref())))
    })
}

fn measure(k: &TestKeyboard, moving_screen: bool) -> Done {
    let over = AtomicBool::new(false);
    std::thread::scope(|s| {
        let screen = moving_screen.then(|| {
            let (link, over) = (k.screen(), &over);
            s.spawn(move || animate(link, over))
        });
        let (mut ms, mut retries, mut lost, mut in_a_row) = (Vec::new(), 0, 0, 0);
        let start = Instant::now();
        for step in 0..FRAMES {
            let sent = Instant::now();
            match k.rainbow(step) {
                Ok(tries) => {
                    ms.push(sent.elapsed().as_secs_f32() * 1000.0);
                    retries += tries - 1;
                    in_a_row = 0;
                }
                Err(_) => (lost, in_a_row) = (lost + 1, in_a_row + 1),
            }
            if in_a_row == 5 || STOP.load(SeqCst) {
                break;
            }
        }
        let secs = start.elapsed().as_secs_f32();
        over.store(true, SeqCst);
        let screen = screen.map(|t| t.join().unwrap_or_else(|_| Err("the animation failed".into()))).transpose();
        stopped()?;
        if in_a_row == 5 {
            return Err("the keyboard stopped answering".into());
        }
        let pictures = screen?;
        let (half, most) = (percentile(&mut ms, 50), percentile(&mut ms, 95));
        println!(
            "RESULT M2 {}, {}: {} frames, median {half:.0} ms, 95% within {most:.0} ms, slowest {:.0} ms, {retries} retries, {lost} lost, {:.1} frames/s",
            link(k.radio()),
            pictures.map_or("still screen".into(), |n| format!("moving screen ({:.1} pictures/s)", n as f32 / secs)),
            ms.len(),
            percentile(&mut ms, 100),
            ms.len() as f32 / secs
        );
        Ok(())
    })
}

/// A bar that runs over the keyboard's screen, 10 pictures a second as the fastest GIF open-sonar plays. Returns how many.
fn animate(screen: Option<crate::gear::ScreenLink>, over: &AtomicBool) -> Result<u32, String> {
    let screen = screen.ok_or("the keyboard's screen cannot be opened")?;
    let mut shown = 0;
    for i in 0.. {
        if over.load(SeqCst) {
            break;
        }
        let start = Instant::now();
        let picture: Vec<u8> = (0..crate::config::SCREEN_BYTES).map(|b| if b % 16 == i % 16 { 0xff } else { 0 }).collect();
        shown += screen.show(&picture).is_ok() as u32;
        std::thread::sleep(Duration::from_millis(100).saturating_sub(start.elapsed()));
    }
    (0..3).find_map(|_| screen.give_back().ok()).ok_or("the screen was not given back: unplug the keyboard and plug it in")?;
    Ok(shown)
}

/// The value that `p` percent of `v` do not exceed.
fn percentile(v: &mut [f32], p: usize) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get((v.len() * p).div_ceil(100).max(1) - 1).copied().unwrap_or(0.0)
}

fn light_battery(hours: f32) -> Done {
    let _app = begin(&format!("KEYBOARD, BATTERY. Shows a still rainbow for {hours} hours and then a moving one (10 pictures a second) for {hours} hours,\nand notes the battery. Needs the keyboard on its receiver, above 40%, and the PC awake. Use it as you always do.\nTime in which the keyboard sleeps does not count. Then the colors of your profile come back.\nIt tells its battery in steps of 5% only: the longer, the more exact."))?;
    let k = keyboard(Some(true))?;
    let own = profile(&k).light;
    let done = [false, true].into_iter().try_for_each(|moving| drain_for(&k, moving, hours));
    done.and(put_back("Colors", &k, |k| k.colors(own.as_ref())))
}

fn drain_for(k: &TestKeyboard, moving: bool, hours: f32) -> Done {
    let what = if moving { "moving" } else { "still" };
    // (awake hours, percent) at the start and whenever the percentage changed.
    let mut levels: Vec<(f32, u8)> = Vec::new();
    let (mut awake, mut last, mut step, mut answers) = (0.0f32, None::<Instant>, 0, false);
    note(&format!("{what}: start"));
    while awake < hours {
        stopped()?;
        if last.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            if crate::headset::gg_running() {
                return Err("SteelSeries GG was started".into());
            }
            let now = k.battery();
            if answers && now.is_some() {
                awake += last.map_or(0.0, |t| t.elapsed().as_secs_f32().min(15.0)) / 3600.0; // no more: the PC slept
            }
            last = Some(Instant::now());
            let was = std::mem::replace(&mut answers, now.is_some());
            if let Some((percent, charging)) = now {
                if charging || percent < if moving { 15 } else { 40 } && levels.is_empty() || percent <= 10 {
                    return Err(format!("the battery is at {percent}%{}", if charging { " and charging" } else { ": charge it first" }));
                }
                if levels.last().is_none_or(|l| l.1 != percent) {
                    levels.push((awake, percent));
                    note(&format!("{what}: {percent}% after {awake:.2} h awake"));
                }
                if !was && !moving {
                    let _ = k.rainbow(0); // it may show its own lights after sleeping
                }
            }
        }
        if moving && answers {
            step += 1;
            let start = Instant::now();
            answers = k.rainbow(step).is_ok(); // else not before it tells its battery again
            std::thread::sleep(Duration::from_millis(100).saturating_sub(start.elapsed()));
        } else {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let total = levels.first().zip(levels.last()).map_or(0, |(a, b)| a.1.saturating_sub(b.1));
    note(&format!("RESULT M3 {what}: {total}% in {awake:.2} h awake{}", per_hour(&levels).map_or(", too few steps for a rate".into(), |r| format!(", {r:.1}% per hour between the first and the last step"))));
    Ok(())
}

/// Percent per hour from the first change to the last. When a step began is only known for changes.
fn per_hour(levels: &[(f32, u8)]) -> Option<f32> {
    let (first, last) = (levels.get(1)?, levels.last()?);
    (last.0 > first.0).then(|| (first.1 as f32 - last.1 as f32) / (last.0 - first.0))
}

/// Say it and keep it: this test takes hours.
fn note(line: &str) {
    println!("{line}");
    let file = crate::config::dir("LOCALAPPDATA").join("light-battery.txt");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_are_changes_not_repeats() {
        let (down, up) = (false, true);
        let w = |list: &[bool]| list.iter().map(|u| (W.0, *u)).collect::<Vec<_>>();
        assert_eq!(presses(&w(&[down, down, down, up]), W.0), (1, 1), "held: Windows repeats it");
        let eased: Vec<bool> = std::iter::once(down).chain([up, down].repeat(10)).chain([up]).collect();
        assert_eq!(presses(&w(&eased), W.0), (11, 11), "10 extra presses");
        assert_eq!(presses(&w(&eased), E.0), (0, 0));
        assert_eq!(presses(&[(W.0, up), (E.0, down), (W.0, down), (E.0, up)], W.0), (1, 0), "an up from before does not count");
    }

    #[test]
    fn windows_lets_it_listen_and_stop() {
        assert!(listen(Duration::ZERO).unwrap_err().contains("no Enter"));
    }

    #[test]
    fn percentiles() {
        let mut v: Vec<f32> = (1..=300).rev().map(|n| n as f32).collect();
        assert_eq!([50, 95, 100].map(|p| percentile(&mut v, p)), [150.0, 285.0, 300.0]);
        assert_eq!((percentile(&mut [7.0], 50), percentile(&mut [], 95)), (7.0, 0.0));
    }

    #[test]
    fn battery_rate_counts_whole_steps() {
        assert_eq!(per_hour(&[(0.0, 80), (0.5, 75), (2.5, 70), (4.5, 65)]), Some(2.5), "the first step began before the test");
        assert_eq!((per_hour(&[(0.0, 80), (0.5, 75)]), per_hour(&[(0.0, 80)]), per_hour(&[])), (None, None, None));
    }

    #[test]
    fn nothing_runs_without_a_name() {
        assert_eq!(run(&[]), 2);
        assert_eq!(run(&["lights".into(), "now".into()]), 2);
        assert_eq!(run(&["light-battery".into(), "99".into()]), 1);
        assert_eq!(run(&["headset-bass".into(), "mic".into()]), 2);
    }
}
