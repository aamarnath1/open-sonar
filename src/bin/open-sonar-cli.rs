//! Console front end for the CLI commands (`open-sonar-cli doctor`, `--version`, `sessions`, ...).
//! open-sonar.exe is a GUI-subsystem program (no console window for the tray app), so PowerShell
//! neither waits for it nor shows or captures its output. This tiny console program runs the
//! open-sonar.exe next to it with the same arguments and the same console, and waits for it.

use windows::Win32::{Foundation::BOOL, System::Console::SetConsoleCtrlHandler};

/// Ctrl+C is for open-sonar.exe: this waits until it is done, so the prompt does not come back before.
unsafe extern "system" fn wait(_: u32) -> BOOL {
    true.into()
}

fn main() {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("open-sonar.exe")));
    let Some(exe) = exe.filter(|p| p.exists()) else {
        eprintln!("open-sonar.exe not found next to open-sonar-cli.exe");
        std::process::exit(2);
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: open-sonar-cli doctor | --version | devices | sessions | headset | restore-pins | ...");
        std::process::exit(2);
    }
    if args[0] == "test" {
        let _ = unsafe { SetConsoleCtrlHandler(Some(wait), true) };
    }
    match std::process::Command::new(exe).args(&args).status() {
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("could not run open-sonar.exe: {e}");
            std::process::exit(1);
        }
    }
}
