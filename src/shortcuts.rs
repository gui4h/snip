//! Optional screenshot shortcuts. The hook lives on the UI thread and only
//! consumes the two capture chords, including their repeats and key releases.
use std::cell::Cell;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const KEY: PCWSTR = w!("Software\\Snip");
const VALUE: PCWSTR = w!("WindowsShortcuts");

thread_local! {
    static TARGET: Cell<HWND> = Cell::new(HWND::default());
    static HOOK: Cell<HHOOK> = Cell::new(HHOOK::default());
    static HELD: Cell<u8> = const { Cell::new(0) };
}

pub fn enabled() -> bool {
    !HOOK.get().is_invalid()
}

pub fn restore(hwnd: HWND) -> Result<()> {
    let (mut value, mut size) = (0u32, 4u32);
    let read = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, KEY, VALUE, RRF_RT_REG_DWORD, None,
            Some((&raw mut value).cast()), Some(&mut size))
    };
    if read.is_ok() && value == 1 {
        install(hwnd)?;
    }
    Ok(())
}

pub fn toggle(hwnd: HWND) -> Result<()> {
    let on = !enabled();
    if on {
        install(hwnd)?;
    }
    let value = u32::from(on);
    let saved = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, KEY, VALUE, REG_DWORD.0, Some((&raw const value).cast()), 4).ok()
    };
    // Roll back a failed enable, or release the keys after a successful disable.
    let keep_enabled = if saved.is_ok() { on } else { !on };
    if !keep_enabled {
        remove();
    }
    saved
}

fn install(hwnd: HWND) -> Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(shortcut), Some(module.into()), 0)?;
        TARGET.set(hwnd);
        HOOK.set(hook);
    }
    Ok(())
}

pub fn remove() {
    let hook = HOOK.take();
    if !hook.is_invalid() {
        unsafe { let _ = UnhookWindowsHookEx(hook); }
    }
    TARGET.take();
    HELD.set(0);
}

fn matches_key(key: VIRTUAL_KEY, win: bool, shift: bool, ctrl: bool, alt: bool) -> bool {
    !ctrl && !alt && ((key == VK_S && win && shift) || (key == VK_SNAPSHOT && !win && !shift))
}

unsafe extern "system" fn shortcut(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code == 0 && enabled() {
            let key = VIRTUAL_KEY((*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode as u16);
            if key == VK_S || key == VK_SNAPSHOT {
                let bit = if key == VK_S { 1 } else { 2 };
                let released = matches!(wp.0 as u32, WM_KEYUP | WM_SYSKEYUP);
                if HELD.get() & bit != 0 {
                    if released {
                        HELD.set(HELD.get() & !bit);
                    }
                    return LRESULT(1);
                }
                let down = |k: VIRTUAL_KEY| GetAsyncKeyState(k.0 as i32) < 0;
                if !released && matches_key(key, down(VK_LWIN) || down(VK_RWIN), down(VK_SHIFT), down(VK_CONTROL), down(VK_MENU))
                    && PostMessageW(Some(TARGET.get()), WM_HOTKEY, WPARAM(0), LPARAM(0)).is_ok()
                {
                    HELD.set(HELD.get() | bit);
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_capture_chords_match() {
        for bits in 0..16 {
            for key in [VK_S, VK_SNAPSHOT, VK_A] {
                let matched = matches_key(key, bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
                assert_eq!(matched, (key == VK_S && bits == 3) || (key == VK_SNAPSHOT && bits == 0));
            }
        }
    }
}
