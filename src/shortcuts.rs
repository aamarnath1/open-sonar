//! Which keys do something together with Ctrl, Alt or Win, by app: for the shortcut lights.
//! A line per app and combination; more apps are welcome.

use crate::keys::{ALT, CTRL, SHIFT, WIN};

const BROWSERS: &[&str] = &["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "zen.exe"];
const CODE: &[&str] = &["code.exe", "cursor.exe", "windsurf.exe", "code - insiders.exe"];
const OFFICE: &[&str] = &["winword.exe", "excel.exe", "powerpnt.exe", "outlook.exe"];
const TERMINAL: &[&str] = &["windowsterminal.exe"];

/// (apps, combination, keys). No apps = Windows itself, everywhere.
pub const LIST: &[(&[&str], u8, &str)] = &[
    (&[], WIN, "A C D E G H I K L M N P Q R S T U V W X Z , . + - Tab Space Up Down Left Right Home 1 2 3 4 5 6 7 8 9 0"),
    (&[], WIN | SHIFT, "S Left Right Up Down M"),
    (&[], WIN | CTRL, "D F4 Left Right Enter V"),
    (&[], WIN | ALT, "R G B K"),
    (&[], ALT, "Tab F4 Esc Space Enter Left Right Up"),
    (BROWSERS, CTRL, "A C D F G H J K L N O P R S T U V W X Z + - 0 1 2 3 4 5 6 7 8 9 Tab Enter F4 F5"),
    (BROWSERS, CTRL | SHIFT, "A B C D I J N O R T V W Tab Del"),
    (BROWSERS, ALT, "Tab F4 Left Right Home D E F Space"),
    (CODE, CTRL, "A B C D F G H J K L N O P R S V W X Y Z / ` , + - 0 1 2 3 Enter Tab Space Home End F4"),
    (CODE, CTRL | SHIFT, "C E F G H I K L M N O P S T V W X Y Z ` Enter Tab"),
    (CODE, ALT, "Tab F4 Up Down Left Right Z 1 2 3"),
    (&["discord.exe"], CTRL, "A C F I K R V X Z , / + - 0 Tab"),
    (&["discord.exe"], CTRL | SHIFT, "A D H I M N U Tab"),
    (&["discord.exe"], ALT, "Tab F4 Up Down Left Right"),
    (&["spotify.exe"], CTRL, "A C F K L N P R S V X Z Up Down Left Right"),
    (&["spotify.exe"], ALT, "Tab F4 Left Right"),
    (&["explorer.exe"], CTRL, "A C E F L N R T V W X Y Z + - Tab 1 2 3 4 5 6 7 8"),
    (&["explorer.exe"], CTRL | SHIFT, "C N Esc"),
    (&["explorer.exe"], ALT, "Tab F4 Up Left Right D P Enter"),
    (&["photoshop.exe"], CTRL, "A B C D E F G H I J K L M N O P Q R S T U V W X Z + - 0 1"),
    (&["photoshop.exe"], CTRL | SHIFT, "A C D E G I J N O S U V X Z"),
    (&["adobe premiere pro.exe"], CTRL, "A C D E F G I K L M N O P Q R S T U V W X Z"),
    (&["obs64.exe"], CTRL, "C V X Z"),
    (&["claude.exe", "chatgpt.exe", "slack.exe", "notion.exe"], CTRL, "A B C F I K N R V W X Y Z , / + - 0"),
    (OFFICE, CTRL, "A B C D E F G H I J K L N O P R S U V W X Y Z 1 2 5 Enter Home End"),
    (TERMINAL, CTRL, "A C D F L R U V W + - 0 , Tab"),
    (TERMINAL, CTRL | SHIFT, "C D F N P T V W 1 2 3 Tab"),
];

/// What nearly every program knows, for apps that are not in the list.
const COMMON: &str = "A C F N O P S V X Y Z";

pub fn keys(app: &str, mods: u8) -> Vec<&'static str> {
    let list = |mine: &dyn Fn(&[&str]) -> bool| -> Vec<&'static str> { LIST.iter().filter(|x| x.1 == mods && mine(x.0)).flat_map(|x| x.2.split(' ')).collect() };
    let own = list(&|apps| apps.contains(&app));
    match own.is_empty() {
        false => own,
        true if mods == CTRL => COMMON.split(' ').collect(),
        true => list(&|apps| apps.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_has_its_own_keys_others_the_common_ones() {
        assert!(keys("chrome.exe", CTRL).contains(&"T") && !keys("notepad.exe", CTRL).contains(&"T"));
        assert!(keys("notepad.exe", CTRL).contains(&"S"));
        assert!(keys("chrome.exe", WIN).contains(&"E"), "Windows' own work everywhere");
        assert!(keys("chrome.exe", ALT).contains(&"D") && !keys("game.exe", ALT).contains(&"D"));
        assert!(keys("game.exe", CTRL | SHIFT).is_empty());
    }
}
