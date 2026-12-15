//! Browser keyboard shortcuts, shared by every platform: key codes are Windows
//! virtual-key codes (Linux translates its key values to them, see linux/hooks.rs).

/// The browser command for a key press, as the toolbar's IPC message.
/// Same keys as ui/chrome.html, so they work wherever the focus is.
pub fn shortcut(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<&'static str> {
    const TAB: u32 = 0x09;
    const ESC: u32 = 0x1B;
    const LEFT: u32 = 0x25;
    const RIGHT: u32 = 0x27;
    const F5: u32 = 0x74;
    const F9: u32 = 0x78;
    const F6: u32 = 0x75;
    const F11: u32 = 0x7A;
    const HOME: u32 = 0x24;
    const SELECT: [&str; 9] = [
        r#"{"cmd":"select","n":1}"#, r#"{"cmd":"select","n":2}"#, r#"{"cmd":"select","n":3}"#,
        r#"{"cmd":"select","n":4}"#, r#"{"cmd":"select","n":5}"#, r#"{"cmd":"select","n":6}"#,
        r#"{"cmd":"select","n":7}"#, r#"{"cmd":"select","n":8}"#, r#"{"cmd":"select","n":9}"#,
    ];
    let letter = |c: char| vk == c as u32;
    Some(match () {
        _ if ctrl && shift && letter('T') => r#"{"cmd":"reopen"}"#,
        _ if ctrl && letter('T') => r#"{"cmd":"new"}"#,
        _ if ctrl && letter('W') => r#"{"cmd":"close"}"#,
        _ if ctrl && (letter('L') || letter('K')) => r#"{"cmd":"focus_url"}"#,
        _ if ctrl && letter('R') => r#"{"cmd":"reload"}"#,
        _ if ctrl && shift && letter('B') => r#"{"cmd":"toggle_bar"}"#,
        _ if ctrl && shift && letter('O') => r#"{"cmd":"page","page":"bookmarks"}"#,
        _ if ctrl && shift && letter('N') => r#"{"cmd":"private"}"#,
        _ if ctrl && letter('D') => r#"{"cmd":"bookmark"}"#,
        _ if ctrl && letter('H') => r#"{"cmd":"page","page":"history"}"#,
        _ if ctrl && letter('J') => r#"{"cmd":"page","page":"downloads"}"#,
        _ if ctrl && letter('N') => r#"{"cmd":"new"}"#,
        _ if ctrl && !shift && (0x31..=0x39).contains(&vk) => SELECT[(vk - 0x31) as usize],
        _ if ctrl && (vk == 0xBB || vk == 0x6B) => r#"{"cmd":"zoom","step":1}"#,
        _ if ctrl && (vk == 0xBD || vk == 0x6D) => r#"{"cmd":"zoom","step":-1}"#,
        _ if ctrl && (vk == 0x30 || vk == 0x60) => r#"{"cmd":"zoom","step":0}"#,
        _ if vk == F6 => r#"{"cmd":"focus_url"}"#,
        _ if vk == F11 => r#"{"cmd":"fullscreen"}"#,
        _ if alt && vk == HOME => r#"{"cmd":"home"}"#,
        _ if ctrl && vk == TAB && shift => r#"{"cmd":"cycle","dir":-1}"#,
        _ if ctrl && vk == TAB => r#"{"cmd":"cycle","dir":1}"#,
        _ if shift && vk == ESC => r#"{"cmd":"taskmgr"}"#,
        _ if vk == F5 => r#"{"cmd":"reload"}"#,
        _ if vk == F9 => r#"{"cmd":"reader"}"#,
        _ if alt && vk == LEFT => r#"{"cmd":"back"}"#,
        _ if alt && vk == RIGHT => r#"{"cmd":"forward"}"#,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::shortcut;

    #[test]
    fn keys() {
        assert_eq!(shortcut('L' as u32, true, false, false), Some(r#"{"cmd":"focus_url"}"#));
        assert_eq!(shortcut('T' as u32, true, true, false), Some(r#"{"cmd":"reopen"}"#));
        assert_eq!(shortcut('L' as u32, false, false, false), None);
        assert_eq!(shortcut(0x25, false, false, true), Some(r#"{"cmd":"back"}"#));
    }
}
