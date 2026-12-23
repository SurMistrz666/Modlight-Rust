//! The picture on the general pasteboard as encoded bytes, for the app to decode under
//! its own limits (`modlight_core::image_decode`). arboard decodes it itself, without
//! any limit of ours.

/// The PNG or TIFF bytes on the pasteboard, when it holds a picture.
pub fn image_bytes() -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        mac::image_bytes()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Puts a picture on the pasteboard, in place of what is there: the PNG as it is. The
/// system makes a TIFF of it for a program that asks for one, and both have the size the
/// PNG says (`modlight_core::density`). arboard puts a TIFF alone, a pixel to a point.
#[cfg(target_os = "macos")]
pub fn set_png(png: &[u8]) -> bool {
    mac::set_png(&objc2_app_kit::NSPasteboard::generalPasteboard(), png)
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSPasteboard, NSPasteboardItem, NSPasteboardTypePNG, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSArray, NSData};

    pub fn set_png(pasteboard: &NSPasteboard, png: &[u8]) -> bool {
        autoreleasepool(|_| {
            let item = NSPasteboardItem::new();
            // SAFETY: the type constant is AppKit's own.
            let kind = unsafe { NSPasteboardTypePNG };
            if !item.setData_forType(&NSData::with_bytes(png), kind) {
                return false;
            }
            pasteboard.clearContents();
            let items = [ProtocolObject::from_retained(item)];
            pasteboard.writeObjects(&NSArray::from_retained_slice(&items))
        })
    }

    pub fn image_bytes() -> Option<Vec<u8>> {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            // SAFETY: the type constants are AppKit's own.
            let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
            // A type the pasteboard holds as it is comes first: asking for TIFF when only
            // PNG is there has the system convert it, decoding it with no limit of ours.
            if let Some(types) = pasteboard.types() {
                for kind in [png, tiff] {
                    if types.iter().any(|t| &*t == kind)
                        && let Some(data) = pasteboard.dataForType(kind)
                    {
                        return Some(data.to_vec());
                    }
                }
            }
            // Anything else the system can turn into TIFF (what arboard asked for).
            pasteboard.dataForType(tiff).map(|data| data.to_vec())
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use objc2::AllocAnyThread;
    use objc2_app_kit::{NSImage, NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeTIFF};

    /// A copied capture of a Retina screen: programs that ask for a PNG got none, and the
    /// others a picture twice as large as it had been. On a pasteboard of the test's own,
    /// never the person's.
    #[test]
    fn a_copied_picture_has_the_size_it_had_on_the_screen() {
        let picture = image::RgbaImage::from_pixel(200, 100, image::Rgba([200, 30, 40, 255]));
        let png = modlight_core::tasks::image::png_at(&picture, Some(2.0));
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        assert!(super::mac::set_png(&pasteboard, &png));
        // SAFETY: the type constants are AppKit's own.
        let (kind, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        let held = pasteboard.dataForType(kind).expect("a PNG");
        assert_eq!(held.to_vec(), png);
        let offered = pasteboard.types().unwrap();
        assert!(offered.iter().any(|kind| &*kind == tiff), "a TIFF, too");
        let pasted = NSImage::initWithPasteboard(NSImage::alloc(), &pasteboard).unwrap();
        assert_eq!((pasted.size().width, pasted.size().height), (100.0, 50.0));
        // SAFETY: it takes nothing and answers nothing; nobody else uses this pasteboard.
        let () = unsafe { objc2::msg_send![&pasteboard, releaseGlobally] };
    }
}
