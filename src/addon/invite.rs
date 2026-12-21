//! Write a private invite only when the player explicitly asks to copy it.

use windows_sys::Win32::{
    Foundation::GlobalFree,
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

const UNAVAILABLE: &str = "Clipboard unavailable. Reveal the invite code and copy it manually.";

fn invite_text(code: &str) -> Option<[u16; 7]> {
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let mut text = [0; 7];
    for (unit, byte) in text.iter_mut().zip(code.bytes()) {
        *unit = u16::from(byte);
    }
    Some(text)
}

pub(super) fn copy(code: &str) -> Result<(), &'static str> {
    let text = invite_text(code).ok_or("No valid private invite code to copy.")?;
    unsafe {
        let owner = GetForegroundWindow();
        let mut pid = 0;
        if owner.is_null() || GetWindowThreadProcessId(owner, &mut pid) == 0 || pid != std::process::id() {
            return Err(UNAVAILABLE);
        }

        // Prepare the complete NUL-terminated string before touching the clipboard.
        let block = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, std::mem::size_of_val(&text));
        if block.is_null() {
            return Err(UNAVAILABLE);
        }
        let dst = GlobalLock(block).cast::<u16>();
        if dst.is_null() {
            GlobalFree(block);
            return Err(UNAVAILABLE);
        }
        dst.copy_from_nonoverlapping(text.as_ptr(), text.len());
        GlobalUnlock(block);

        // Never wait for another application. Windows takes the block only on success.
        if GetForegroundWindow() != owner || OpenClipboard(owner) == 0 {
            GlobalFree(block);
            return Err(UNAVAILABLE);
        }
        let copied = EmptyClipboard() != 0 && !SetClipboardData(u32::from(CF_UNICODETEXT), block).is_null();
        CloseClipboard();
        if !copied {
            GlobalFree(block);
            return Err(UNAVAILABLE);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::invite_text;

    #[test]
    fn invite_is_six_ascii_letters_or_digits_followed_by_a_terminator() {
        assert_eq!(invite_text("AbC123"), Some([65, 98, 67, 49, 50, 51, 0]));
        for code in ["", "ABC12", "ABC1234", "A-1234", "AB 123", "AB\x00123", "é1234"] {
            assert!(invite_text(code).is_none());
        }
    }
}
