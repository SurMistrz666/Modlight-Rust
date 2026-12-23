//! Text recognition with Apple's Vision framework (`VNRecognizeTextRequest`), the macOS
//! counterpart of `Windows.Media.Ocr`. A picture in, the recognised lines out. Vision
//! needs no permission; it runs on the calling thread.

#[cfg(target_os = "macos")]
use modlight_core::read_text::{self, Line, Place, Word};

/// The languages Vision recognises at the accurate level, as BCP 47 tags ("en-US").
#[cfg(target_os = "macos")]
pub fn languages() -> Vec<String> {
    use objc2_vision::{VNRecognizeTextRequest, VNRequestTextRecognitionLevel};
    objc2::rc::autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        match unsafe { request.supportedRecognitionLanguagesAndReturnError() } {
            Ok(list) => list.iter().map(|s| s.to_string()).collect(),
            Err(error) => {
                log::warn!("Vision lists no languages: {error:?}");
                Vec::new()
            }
        }
    })
}

/// Recognise the text of a picture (PNG or any format Core Image reads) in `language`.
/// Each line as Vision reads it, top to bottom.
#[cfg(target_os = "macos")]
pub fn recognize(image: &[u8], language: &str) -> Result<Vec<String>, String> {
    read(image, &[language], true, |line, _| {
        line.string().to_string()
    })
}

/// Not upstream: the lines of a picture with the place of every word, in several languages
/// at once (the first one first). As the letters are, without a dictionary: an address or a
/// key is no word.
#[cfg(target_os = "macos")]
pub fn read_lines(image: &[u8], languages: &[&str]) -> Result<Vec<Line>, String> {
    use objc2_foundation::NSRange;
    let place = |b: objc2_core_foundation::CGRect| Place {
        left: b.origin.x as f32,
        top: (1.0 - b.origin.y - b.size.height) as f32,
        right: (b.origin.x + b.size.width) as f32,
        bottom: (1.0 - b.origin.y) as f32,
    };
    read(image, languages, false, |line, whole| {
        let text = line.string().to_string();
        let units = |t: &str| t.encode_utf16().count();
        let words = read_text::words(&text)
            .filter_map(|range| {
                let of = NSRange::new(units(&text[..range.start]), units(&text[range.clone()]));
                // SAFETY: the range is one of this very text, in UTF-16 units.
                let found = unsafe { line.boundingBoxForRange_error(of) }.ok()?;
                Some(Word {
                    range,
                    place: place(unsafe { found.boundingBox() }),
                })
            })
            .collect();
        Line {
            text,
            place: place(whole),
            words,
        }
    })
}

#[cfg(target_os = "macos")]
fn read<T>(
    image: &[u8],
    languages: &[&str],
    correct: bool,
    each: impl Fn(&objc2_vision::VNRecognizedText, objc2_core_foundation::CGRect) -> T,
) -> Result<Vec<T>, String> {
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
    };
    objc2::rc::autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(correct);
        let languages: Vec<_> = languages.iter().map(|l| NSString::from_str(l)).collect();
        request.setRecognitionLanguages(&NSArray::from_retained_slice(&languages));
        let data = NSData::with_bytes(image);
        let options = NSDictionary::new();
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &data,
            &options,
        );
        let as_request: &VNRequest = &request;
        let requests = NSArray::from_slice(&[as_request]);
        handler
            .performRequests_error(&requests)
            .map_err(|e| e.localizedDescription().to_string())?;
        let mut lines = Vec::new();
        if let Some(results) = request.results() {
            for observation in results.iter() {
                let candidates = observation.topCandidates(1);
                if let Some(best) = candidates.firstObject() {
                    lines.push(each(&best, unsafe { observation.boundingBox() }));
                }
            }
        }
        Ok(lines)
    })
}

#[cfg(not(target_os = "macos"))]
pub fn languages() -> Vec<String> {
    Vec::new()
}

#[cfg(not(target_os = "macos"))]
pub fn recognize(_image: &[u8], _language: &str) -> Result<Vec<String>, String> {
    Err("Text recognition needs macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub fn read_lines(
    _image: &[u8],
    _languages: &[&str],
) -> Result<Vec<modlight_core::read_text::Line>, String> {
    Err("Text recognition needs macOS".into())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    /// Run by hand (`cargo test -p modlight-macos -- --ignored ocr`): Vision on a picture
    /// of text. No window, no permission.
    #[test]
    #[ignore]
    fn vision_reads_a_line() {
        assert!(super::languages().iter().any(|l| l.starts_with("en")));
        let png = std::fs::read(std::env::var("MODLIGHT_OCR_SAMPLE").expect("a sample PNG"))
            .expect("readable");
        let lines = super::recognize(&png, "en-US").expect("recognised");
        assert!(!lines.is_empty(), "{lines:?}");
        println!("{lines:?}");
        for line in super::read_lines(&png, &["pl-PL", "en-US"]).expect("read") {
            let places: Vec<String> = (line.words.iter())
                .map(|w| {
                    let p = w.place;
                    let text = &line.text[w.range.clone()];
                    format!("{text} {:.3}-{:.3}", p.left, p.right)
                })
                .collect();
            println!(
                "{:.3}-{:.3} {}",
                line.place.top,
                line.place.bottom,
                places.join(" | ")
            );
        }
    }
}
