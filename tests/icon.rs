//! The icon is put together by hand in `build.rs`, so ask Windows to read it.

use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
use windows::core::HSTRING;

#[test]
fn program_carries_its_icon() {
    let program = HSTRING::from(env!("CARGO_BIN_EXE_snip"));
    let (mut large, mut small) = (HICON::default(), HICON::default());
    unsafe {
        assert_eq!(ExtractIconExW(&program, -1, None, None, 0), 1, "number of icons");
        assert_eq!(ExtractIconExW(&program, 0, Some(&mut large), Some(&mut small), 1), 2, "large and small");
        DestroyIcon(large).unwrap();
        DestroyIcon(small).unwrap();
    }
}
