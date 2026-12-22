//! Where finished snips go: clipboard and PNG files.

use std::fs::{File, remove_file};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{E_FAIL, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BI_BITFIELDS, BITMAPV5HEADER, LCS_GM_IMAGES};
use windows::Win32::Graphics::GdiPlus as gp;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Shell::{FOLDERID_Screenshots, KF_FLAG_CREATE, SHGetKnownFolderPath};
use windows::core::{BOOL, Error, GUID, HSTRING, PCWSTR, PWSTR, Result, w};

use crate::gfx::{Bitmap, FORMAT_ARGB, Image};

const PNG: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
const CF_DIBV5: u32 = 17;
const SRGB: u32 = 0x7352_4742;

fn check(status: gp::Status) -> Result<()> {
    if status == gp::Ok {
        Ok(())
    } else {
        Err(Error::new(E_FAIL, format!("GDI+ could not write the image (status {})", status.0)))
    }
}

pub fn save_png(image: &Image, path: &Path) -> Result<()> {
    let bitmap = Bitmap::read(image);
    check(unsafe { gp::GdipSaveImageToFile(bitmap.raw.cast(), &HSTRING::from(path), &PNG, null()) })
}

/// Reads an image file. The file is closed again when this returns.
pub fn load(path: &Path) -> Result<Image> {
    let failed = || Error::new(E_FAIL, format!("Could not open {} as an image", path.display()));
    let mut bitmap = null_mut();
    if unsafe { gp::GdipCreateBitmapFromFile(&HSTRING::from(path), &mut bitmap) } != gp::Ok {
        return Err(failed());
    }
    let (mut w, mut h) = (0, 0);
    unsafe {
        gp::GdipGetImageWidth(bitmap.cast(), &mut w);
        gp::GdipGetImageHeight(bitmap.cast(), &mut h);
    }
    let mut px = vec![0u32; w as usize * h as usize];
    // GDI+ converts to our pixel layout and writes straight into `px`.
    let mut data = gp::BitmapData {
        Width: w,
        Height: h,
        Stride: w as i32 * 4,
        PixelFormat: FORMAT_ARGB,
        Scan0: px.as_mut_ptr().cast(),
        Reserved: 0,
    };
    let area = gp::Rect { X: 0, Y: 0, Width: w as i32, Height: h as i32 };
    let how = (gp::ImageLockModeRead.0 | gp::ImageLockModeUserInputBuf.0) as u32;
    let status = unsafe {
        let status = gp::GdipBitmapLockBits(bitmap, &area, how, FORMAT_ARGB, &mut data);
        if status == gp::Ok {
            gp::GdipBitmapUnlockBits(bitmap, &mut data);
        }
        gp::GdipDisposeImage(bitmap.cast());
        status
    };
    if status == gp::Ok && !px.is_empty() { Ok(Image { w: w as i32, h: h as i32, px }) } else { Err(failed()) }
}

/// Views plain integers without padding as bytes.
fn bytes<T>(values: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

fn dib_size(image: &Image) -> usize {
    size_of::<BITMAPV5HEADER>() + image.px.len() * 4
}

/// Bitmap in the clipboard's layout: header, then rows from bottom to top.
fn write_dib(image: &Image, out: &mut [u8]) {
    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: image.w,
        bV5Height: image.h,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: (image.px.len() * 4) as u32,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: SRGB,
        bV5Intent: LCS_GM_IMAGES as u32,
        ..Default::default()
    };
    let (head, body) = out.split_at_mut(size_of_val(&header));
    head.copy_from_slice(bytes(&[header]));
    let w = image.w as usize;
    for (to, row) in body.chunks_exact_mut(w * 4).zip(image.px.rchunks_exact(w)) {
        to.copy_from_slice(bytes(row));
    }
}

/// The bitmap in memory that can be handed to the clipboard.
fn dib_in_memory(image: &Image) -> Result<HGLOBAL> {
    unsafe {
        let memory = GlobalAlloc(GHND, dib_size(image))?;
        write_dib(image, std::slice::from_raw_parts_mut(GlobalLock(memory).cast(), dib_size(image)));
        // Reports "error" when the lock count reaches zero, which is the goal.
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

fn png_in_memory(image: &Image) -> Result<HGLOBAL> {
    let bitmap = Bitmap::read(image);
    unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), false)?;
        check(gp::GdipSaveImageToStream(bitmap.raw.cast(), &stream, &PNG, null()))?;
        GetHGlobalFromStream(&stream)
    }
}

/// Puts the image on the clipboard. `owner` must be a real window: without
/// one, Windows refuses the data after the clipboard has been emptied.
pub fn copy(owner: HWND, image: &Image) -> Result<()> {
    // Everything slow happens before the clipboard is locked for other apps.
    let dib = dib_in_memory(image)?;
    // Many programs drop the alpha of a DIB; PNG keeps freeform edges.
    let png = if image.is_opaque() { None } else { Some(png_in_memory(image)?) };
    unsafe {
        // Clipboard managers often hold it open for a moment.
        let mut attempts = 0;
        while let Err(e) = OpenClipboard(Some(owner)) {
            attempts += 1;
            if attempts == 20 {
                return Err(e);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let put = || {
            EmptyClipboard()?;
            SetClipboardData(CF_DIBV5, Some(HANDLE(dib.0)))?;
            if let Some(png) = png {
                SetClipboardData(RegisterClipboardFormatW(w!("PNG")), Some(HANDLE(png.0)))?;
            }
            Ok(())
        };
        let result = put();
        let _ = CloseClipboard();
        result
    }
}

/// Same naming as Snipping Tool, without the extension:
/// `Screenshot 2026-12-21 153000`.
fn file_stem() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Where Windows keeps screenshots, also when that folder was moved.
/// `SNIP_FOLDER` replaces it, so tests stay out of the user's pictures.
pub fn screenshots_folder() -> Result<PathBuf> {
    if let Some(folder) = std::env::var_os("SNIP_FOLDER") {
        return Ok(folder.into());
    }
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_CREATE, None)?;
        let folder = path.to_hstring().to_os_string().into();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(folder)
    }
}

/// Creates an empty file under a name nobody uses yet. Two snips can fall in
/// the same second, and an existing picture must never be overwritten.
fn reserve(folder: &Path, stem: &str) -> std::io::Result<PathBuf> {
    let mut number = 0;
    loop {
        let suffix = if number == 0 { String::new() } else { format!(" ({number})") };
        let path = folder.join(format!("{stem}{suffix}.png"));
        match File::create_new(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(e),
        }
    }
}

fn save_to_screenshots(image: &Image, stem: &str) -> Result<()> {
    let folder = screenshots_folder()?;
    let path = reserve(&folder, stem)
        .map_err(|e| Error::new(E_FAIL, format!("Could not save the snip in {}: {e}", folder.display())))?;
    save_png(image, &path).inspect_err(|_| {
        // Only the empty file made above.
        let _ = remove_file(&path);
    })
}

static SAVES: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Saves the untouched snip like Snipping Tool does. Encoding takes a while,
/// so it runs beside the window; `done` is called on that other thread.
pub fn auto_save(image: Arc<Image>, done: impl FnOnce(Result<()>) + Send + 'static) {
    let stem = file_stem();
    let save = std::thread::spawn(move || done(save_to_screenshots(&image, &stem)));
    let mut saves = SAVES.lock().unwrap();
    saves.retain(|s| !s.is_finished());
    saves.push(save);
}

/// Call before exiting: ending the process would cut files short.
pub fn finish_saves() {
    let saves = std::mem::take(&mut *SAVES.lock().unwrap());
    saves.into_iter().for_each(|s| drop(s.join()));
}

/// Asks where to save. `Ok(None)` means the user cancelled.
pub fn ask_save(owner: HWND) -> Result<Option<PathBuf>> {
    let flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY;
    ask(owner, &format!("{}.png", file_stem()), w!("PNG image (*.png)\0*.png\0"), flags, |d| unsafe { GetSaveFileNameW(d) })
}

/// Asks which image to open. `Ok(None)` means the user cancelled.
pub fn ask_open(owner: HWND) -> Result<Option<PathBuf>> {
    let filter = w!("Images\0*.png;*.jpg;*.jpeg;*.jfif;*.bmp;*.gif\0");
    ask(owner, "", filter, OFN_FILEMUSTEXIST | OFN_HIDEREADONLY, |d| unsafe { GetOpenFileNameW(d) })
}

fn ask(
    owner: HWND, name: &str, filter: PCWSTR, flags: OPEN_FILENAME_FLAGS, show: impl FnOnce(&mut OPENFILENAMEW) -> BOOL,
) -> Result<Option<PathBuf>> {
    let mut file = [0u16; 1024];
    for (to, from) in file.iter_mut().zip(name.encode_utf16()) {
        *to = from;
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter,
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrDefExt: w!("png"),
        Flags: flags | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if show(&mut dialog).as_bool() {
        let path = unsafe { PCWSTR(file.as_ptr()).to_hstring() }.to_os_string();
        return Ok(Some(path.into()));
    }
    match unsafe { CommDlgExtendedError() } {
        COMMON_DLG_ERRORS(0) => Ok(None),
        code => Err(Error::new(E_FAIL, format!("The file dialog failed (code {:#x})", code.0))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_bitmap_is_bottom_up_with_a_v5_header() {
        let image = Image { w: 2, h: 2, px: vec![0xFF00_0001, 0xFF00_0002, 0xFF00_0003, 0xFF00_0004] };
        let mut bytes = vec![0; dib_size(&image)];
        write_dib(&image, &mut bytes);
        assert_eq!(bytes.len(), 124 + 16);
        assert_eq!(bytes[..4], 124u32.to_le_bytes());
        let blue: Vec<u8> = bytes[124..].iter().step_by(4).copied().collect();
        assert_eq!(blue, [3, 4, 1, 2]);
    }

    #[test]
    fn saved_png_keeps_colours_and_transparency() {
        crate::gfx::start().unwrap();
        let image = Image { w: 3, h: 1, px: vec![0xFF12_3456, 0x00FF_FFFF, 0x80FF_0000] };
        let path = std::env::temp_dir().join(format!("snip-test-{}.png", std::process::id()));
        save_png(&image, &path).unwrap();
        let mut loaded = std::ptr::null_mut();
        let read: Vec<u32> = unsafe {
            check(gp::GdipCreateBitmapFromFile(&HSTRING::from(path.as_path()), &mut loaded)).unwrap();
            let read = (0..3).map(|x| {
                let mut argb = 0;
                gp::GdipBitmapGetPixel(loaded, x, 0, &mut argb);
                argb
            });
            let read = read.collect();
            gp::GdipDisposeImage(loaded.cast());
            read
        };
        assert_eq!(read, image.px);
        assert_eq!(load(&path).unwrap(), image);
        std::fs::remove_file(&path).unwrap();
        assert!(load(&path).is_err());
    }

    #[test]
    fn saves_in_the_same_second_get_their_own_names() {
        let folder = std::env::temp_dir().join(format!("snip-names-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("Screenshot x.png"), "precious").unwrap();
        let names: Vec<_> = (0..2).map(|_| reserve(&folder, "Screenshot x").unwrap()).collect();
        assert_eq!(names, [folder.join("Screenshot x (1).png"), folder.join("Screenshot x (2).png")]);
        assert_eq!(std::fs::read(folder.join("Screenshot x.png")).unwrap(), b"precious");
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(reserve(&folder, "x").is_err(), "a missing folder is reported");
    }

    #[test]
    fn saving_to_a_missing_folder_is_an_error() {
        crate::gfx::start().unwrap();
        let image = Image { w: 1, h: 1, px: vec![0xFF00_0000] };
        let path = std::env::temp_dir().join("snip-no-such-folder").join("x.png");
        assert!(save_png(&image, &path).is_err());
    }
}
