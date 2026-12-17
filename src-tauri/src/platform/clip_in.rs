//! What ⌘V in a pane can take from the system clipboard: files copied in Finder or Explorer, or an
//! image (a screenshot, "Copy Image" in a browser, a selection in Preview), saved as a PNG in this
//! run's temporary folder so it uploads like any other file.
//!
//! `change` tells the page whether the clipboard changed since Kybl last put something there, so
//! items copied inside Kybl keep winning until something newer is copied elsewhere.
//!
//! macOS reads the pasteboard; Windows reads dropped-file lists (CF_HDROP). Elsewhere, and for
//! images on Windows, the page falls back to the web clipboard.

use serde::Serialize;
use tauri::AppHandle;

#[derive(Serialize, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SystemClip {
    /// Changes whenever anything is copied anywhere (macOS changeCount, Windows sequence number).
    change: Option<i64>,
    /// Local files and folders on the clipboard, in order.
    files: Vec<String>,
    /// An image, written to a temporary PNG.
    image: Option<String>,
}

/// The clipboard's change counter only (`read: false`), or also its files or image. `name` is what a
/// pasted image is called (the page knows the local time: "Pasted image 2026-11-29 at 00.41.12.png").
#[tauri::command]
pub async fn clipboard_contents(app: AppHandle, read: bool, name: Option<String>) -> Result<SystemClip, String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        // AppKit wants the pasteboard on the main thread
        app.run_on_main_thread(move || {
            let _ = tx.send(mac::read(read));
        })
        .map_err(|e| e.to_string())?;
        let (change, files, image) = rx.await.map_err(|_| "Couldn't reach the clipboard".to_string())?;
        let mut out = SystemClip { change: Some(change), files, image: None };
        if out.files.is_empty()
            && let Some((bytes, png)) = image
        {
            out.image = Some(save_image(&app, bytes, png, image_name(name.as_deref())).await?);
        }
        Ok(out)
    }
    #[cfg(windows)]
    {
        let _ = (app, name);
        Ok(tokio::task::spawn_blocking(move || win::read(read)).await.unwrap_or_default())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, read, name);
        Ok(SystemClip::default())
    }
}

/// The page's name for a pasted image, made safe for a file name (always ending in .png).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn image_name(sent: Option<&str>) -> String {
    const PLAIN: &str = "Pasted image.png";
    let base = super::temp_file_name(sent.unwrap_or(PLAIN), true);
    let sent_last = sent.and_then(|n| n.rsplit(['/', '\\']).find(|p| !p.is_empty())).unwrap_or(PLAIN);
    // temp_file_name swaps a name it can't use for a photo name: a pasted image keeps its own
    if base != sent_last {
        return PLAIN.into();
    }
    if base.to_ascii_lowercase().ends_with(".png") { base } else { format!("{base}.png") }
}

#[cfg(target_os = "macos")]
async fn save_image(app: &AppHandle, bytes: Vec<u8>, png: bool, name: String) -> Result<String, String> {
    let temp = std::path::PathBuf::from(super::temp_folder(app.clone()).await?);
    let path = tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, String> {
        let png_bytes = if png { bytes } else { to_png(&bytes)? };
        let dir = temp.join(format!("paste-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't save the image: {e}"))?;
        let path = dir.join(name);
        std::fs::write(&path, png_bytes).map_err(|e| format!("Couldn't save the image: {e}"))?;
        Ok(path)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(path.to_string_lossy().into_owned())
}

/// Any image the `image` crate reads (the pasteboard's TIFF) as PNG bytes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes).map_err(|_| "The image on the clipboard can't be read".to_string())?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| format!("Couldn't save the image: {e}"))?;
    Ok(out.into_inner())
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{class, msg_send, runtime::AnyObject, runtime::Bool};
    use std::ffi::{CStr, CString};

    unsafe fn nsstring(s: &str) -> *mut AnyObject {
        let c = CString::new(s).unwrap_or_default();
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
    }

    /// (changeCount, file paths, image bytes and whether they are PNG already).
    #[allow(clippy::type_complexity)]
    pub fn read(read: bool) -> (i64, Vec<String>, Option<(Vec<u8>, bool)>) {
        unsafe {
            let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            if pb.is_null() {
                return (0, Vec::new(), None);
            }
            let change: isize = msg_send![pb, changeCount];
            if !read {
                return (change as i64, Vec::new(), None);
            }
            // file URLs only (a copied web link is a URL too, but no file)
            let classes: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: class!(NSURL)];
            let yes: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: Bool::YES];
            let key = nsstring("NSPasteboardURLReadingFileURLsOnlyKey");
            let opts: *mut AnyObject = msg_send![class!(NSDictionary), dictionaryWithObject: yes, forKey: key];
            let urls: *mut AnyObject = msg_send![pb, readObjectsForClasses: classes, options: opts];
            let mut files = Vec::new();
            if !urls.is_null() {
                let n: usize = msg_send![urls, count];
                for i in 0..n {
                    let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
                    let path: *mut AnyObject = msg_send![url, path];
                    if path.is_null() {
                        continue;
                    }
                    let c: *const std::ffi::c_char = msg_send![path, UTF8String];
                    if !c.is_null() {
                        files.push(CStr::from_ptr(c).to_string_lossy().into_owned());
                    }
                }
            }
            // files copied in Finder also carry their icons as an image: the files win
            if !files.is_empty() {
                return (change as i64, files, None);
            }
            for (uti, png) in [("public.png", true), ("public.tiff", false), ("public.jpeg", false)] {
                let data: *mut AnyObject = msg_send![pb, dataForType: nsstring(uti)];
                if data.is_null() {
                    continue;
                }
                let len: usize = msg_send![data, length];
                let ptr: *const u8 = msg_send![data, bytes];
                if len == 0 || ptr.is_null() {
                    continue;
                }
                return (change as i64, Vec::new(), Some((std::slice::from_raw_parts(ptr, len).to_vec(), png)));
            }
            (change as i64, Vec::new(), None)
        }
    }
}

#[cfg(windows)]
mod win {
    use super::SystemClip;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard};
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_HDROP: u32 = 15;

    pub fn read(read: bool) -> SystemClip {
        // SAFETY: plain Win32 calls; the clipboard is opened and closed here, and the HDROP is only
        // read while it is open
        unsafe {
            let change = Some(GetClipboardSequenceNumber() as i64);
            if !read || IsClipboardFormatAvailable(CF_HDROP) == 0 {
                return SystemClip { change, ..Default::default() };
            }
            // another app can hold the clipboard for a moment
            let mut opened = false;
            for _ in 0..5 {
                if OpenClipboard(std::ptr::null_mut()) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if !opened {
                return SystemClip { change, ..Default::default() };
            }
            let mut files = Vec::new();
            let h = GetClipboardData(CF_HDROP) as HDROP;
            if !h.is_null() {
                let n = DragQueryFileW(h, u32::MAX, std::ptr::null_mut(), 0);
                for i in 0..n {
                    let len = DragQueryFileW(h, i, std::ptr::null_mut(), 0);
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = DragQueryFileW(h, i, buf.as_mut_ptr(), buf.len() as u32);
                    files.push(String::from_utf16_lossy(&buf[..got as usize]));
                }
            }
            CloseClipboard();
            SystemClip { change, files, image: None }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_image_gets_a_safe_png_name() {
        assert_eq!(image_name(Some("Pasted image 2026-11-29 at 00.41.12.png")), "Pasted image 2026-11-29 at 00.41.12.png");
        assert_eq!(image_name(None), "Pasted image.png");
        assert_eq!(image_name(Some("../../evil")), "evil.png");
        assert_eq!(image_name(Some("a:b.png")), "Pasted image.png");
    }

    #[test]
    fn a_tiff_becomes_a_png() {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 10, 10, 255]));
        let mut tiff = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img).write_to(&mut tiff, image::ImageFormat::Tiff).unwrap();
        let png = to_png(&tiff.into_inner()).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(to_png(b"not an image").is_err());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mac_probe {
    /// Reads (never writes) the real clipboard: `cargo test clip_in::mac_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn what_is_on_the_clipboard() {
        let (change, files, image) = super::mac::read(true);
        println!("change {change} files {files:?} image {:?}", image.map(|(b, png)| (b.len(), png)));
    }
}
