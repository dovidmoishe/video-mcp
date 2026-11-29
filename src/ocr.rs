//! Optional local OCR. These readings are evidence candidates, not ground truth.
use crate::Region;
#[cfg(feature = "native")]
use crate::control::Control;
use serde::Serialize;

/// Per-frame bounds shared by every OCR backend.
#[cfg(feature = "native")]
const MAX_WORDS: usize = 512;
#[cfg(feature = "native")]
const MAX_TEXT_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct TextWord {
    pub text: String,
    /// Normalized full-frame rectangle in display orientation (same space as crop).
    pub region: Region,
}
#[derive(Debug, Clone, Serialize)]
pub struct TextReading {
    pub status: String,
    pub language: Option<String>,
    pub words: Vec<TextWord>,
    pub truncated: bool,
}
#[cfg(feature = "native")]
pub(crate) fn read(
    pixels: &[u8],
    width: u32,
    height: u32,
    source_region: Region,
    control: &Control,
) -> anyhow::Result<TextReading> {
    control.check()?;
    #[cfg(windows)]
    {
        use std::{thread, time::Duration};
        use windows::{
            Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
            Media::Ocr::OcrEngine,
            Storage::Streams::DataWriter,
        };
        let engine = match OcrEngine::TryCreateFromUserProfileLanguages() {
            Ok(engine) => engine,
            Err(e) => {
                return Ok(TextReading {
                    status: format!("unavailable: {e}"),
                    language: None,
                    words: Vec::new(),
                    truncated: false,
                });
            }
        };
        anyhow::ensure!(
            width <= OcrEngine::MaxImageDimension()? && height <= OcrEngine::MaxImageDimension()?,
            "OCR dimensions exceed Windows engine limits"
        );
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        for rgb in pixels.as_chunks::<3>().0 {
            bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
        )?;
        let operation = engine.RecognizeAsync(&bitmap)?;
        // Poll only inside spawn_blocking. On cancellation signal WinRT, then
        // retain bitmap/operation and the worker permit until native work settles.
        while operation.Status()?.0 == 0 {
            if control.check().is_err() {
                let _ = operation.Cancel();
            }
            thread::sleep(Duration::from_millis(5));
        }
        control.check()?;
        let result = operation.GetResults()?;
        let mut words = Vec::new();
        let mut bytes = 0;
        let mut truncated = false;
        'lines: for line in result.Lines()? {
            for word in line.Words()? {
                control.check()?;
                let text = word.Text()?.to_string();
                if words.len() >= MAX_WORDS || bytes + text.len() > MAX_TEXT_BYTES {
                    truncated = true;
                    break 'lines;
                }
                bytes += text.len();
                let rect = word.BoundingRect()?;
                let region = Region {
                    x: source_region.x + f64::from(rect.X) / f64::from(width) * source_region.width,
                    y: source_region.y
                        + f64::from(rect.Y) / f64::from(height) * source_region.height,
                    width: f64::from(rect.Width) / f64::from(width) * source_region.width,
                    height: f64::from(rect.Height) / f64::from(height) * source_region.height,
                };
                words.push(TextWord { text, region });
            }
        }
        Ok(TextReading {
            status: "recognized_unverified".into(),
            language: Some(engine.RecognizerLanguage()?.LanguageTag()?.to_string()),
            words,
            truncated,
        })
    }
    #[cfg(target_os = "macos")]
    {
        vision::read(pixels, width, height, source_region, control)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        tesseract::read(pixels, width, height, source_region, control)
    }
}

/// Apple Vision text recognition. Vision reports lines; each line is split on
/// whitespace and every word is boxed with `boundingBoxForRange:error:` so the
/// output matches the word-level contract of the Windows engine.
#[cfg(all(feature = "native", target_os = "macos"))]
mod vision {
    use super::{MAX_TEXT_BYTES, MAX_WORDS, TextReading, TextWord};
    use crate::{Region, control::Control};
    use objc2::{AnyThread, msg_send, rc::Retained, rc::autoreleasepool};
    use objc2_core_foundation::CGRect;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSRange};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRecognizedText,
        VNRecognizedTextObservation, VNRectangleObservation, VNRequest,
        VNRequestTextRecognitionLevel,
    };

    pub(super) fn read(
        pixels: &[u8],
        width: u32,
        height: u32,
        source_region: Region,
        control: &Control,
    ) -> anyhow::Result<TextReading> {
        // Vision decodes the handler's data through ImageIO; uncompressed BMP
        // keeps the pixels exact and costs one copy.
        let mut bmp = Vec::with_capacity(width as usize * height as usize * 3 + 64);
        image::codecs::bmp::BmpEncoder::new(&mut bmp).encode(
            pixels,
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )?;
        control.check()?;
        // Worker threads have no ambient pool; drain Vision's autoreleased objects per call.
        autoreleasepool(|_| recognize(&bmp, source_region, control))
    }

    fn recognize(
        bmp: &[u8],
        source_region: Region,
        control: &Control,
    ) -> anyhow::Result<TextReading> {
        let data = NSData::with_bytes(bmp);
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &data,
            &NSDictionary::new(),
        );
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        let generic: &VNRequest = &request;
        let requests = NSArray::from_slice(&[generic]);
        // performRequests is synchronous and bounded by the <=2048px detail image;
        // cancellation is observed before and after it, like other native calls.
        if let Err(e) = handler.performRequests_error(&requests) {
            return Ok(unavailable(&e));
        }
        control.check()?;
        // SAFETY: a plain property getter on a live request; it returns a retained NSArray.
        let language = unsafe { request.recognitionLanguages() }
            .firstObject()
            .map(|tag| tag.to_string());
        let mut words = Vec::new();
        let mut bytes = 0;
        let mut truncated = false;
        let observations = request.results().unwrap_or_default();
        'lines: for observation in observations.iter() {
            let Some(candidate) = observation.topCandidates(1).firstObject() else {
                continue;
            };
            let line = candidate.string().to_string();
            for (text, range) in split_words(&line) {
                control.check()?;
                if words.len() >= MAX_WORDS || bytes + text.len() > MAX_TEXT_BYTES {
                    truncated = true;
                    break 'lines;
                }
                let Some(region) = word_box(&candidate, &observation, range)
                    .and_then(|rect| to_frame(rect, source_region))
                else {
                    continue;
                };
                bytes += text.len();
                words.push(TextWord {
                    text: text.to_owned(),
                    region,
                });
            }
        }
        Ok(TextReading {
            status: "recognized_unverified".into(),
            language,
            words,
            truncated,
        })
    }

    fn unavailable(error: &NSError) -> TextReading {
        TextReading {
            status: format!(
                "unavailable: Vision text recognition failed: {}",
                error.localizedDescription()
            ),
            language: None,
            words: Vec::new(),
            truncated: false,
        }
    }

    /// Whitespace-separated words with their UTF-16 ranges, as NSString indexes text.
    fn split_words(line: &str) -> Vec<(&str, NSRange)> {
        let mut out = Vec::new();
        let mut start: Option<(usize, usize)> = None;
        let mut utf16 = 0;
        for (byte, ch) in line.char_indices() {
            if ch.is_whitespace() {
                if let Some((b, u)) = start.take() {
                    out.push((&line[b..byte], NSRange::new(u, utf16 - u)));
                }
            } else if start.is_none() {
                start = Some((byte, utf16));
            }
            utf16 += ch.len_utf16();
        }
        if let Some((b, u)) = start {
            out.push((&line[b..], NSRange::new(u, utf16 - u)));
        }
        out
    }

    /// The word's box, falling back to its line's box if Vision cannot split the line.
    fn word_box(
        candidate: &VNRecognizedText,
        observation: &VNRecognizedTextObservation,
        range: NSRange,
    ) -> Option<CGRect> {
        // SAFETY: `boundingBoxForRange:error:` takes an NSRange within the candidate's
        // string (built by `split_words` from that string's UTF-16 indexes) and returns a
        // nullable VNRectangleObservation, reporting failure through the error out-param
        // that objc2's `error: _` form manages. `boundingBox` is a plain struct getter.
        unsafe {
            let word: Result<Retained<VNRectangleObservation>, Retained<NSError>> =
                msg_send![candidate, boundingBoxForRange: range, error: _];
            match word {
                Ok(word) => Some(word.boundingBox()),
                Err(_) => Some(observation.boundingBox()),
            }
        }
    }

    /// Vision boxes are normalized to the processed image with a lower-left origin;
    /// map them to a top-left, full-frame region through the crop.
    fn to_frame(rect: CGRect, source_region: Region) -> Option<Region> {
        let x0 = rect.origin.x.clamp(0.0, 1.0);
        let x1 = (rect.origin.x + rect.size.width).clamp(0.0, 1.0);
        let top = (1.0 - rect.origin.y - rect.size.height).clamp(0.0, 1.0);
        let bottom = (1.0 - rect.origin.y).clamp(0.0, 1.0);
        (x1 > x0 && bottom > top).then_some(Region {
            x: source_region.x + x0 * source_region.width,
            y: source_region.y + top * source_region.height,
            width: (x1 - x0) * source_region.width,
            height: (bottom - top) * source_region.height,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn words_carry_utf16_ranges() {
            let words = split_words("  BALANCE 248.00  é𝄞x ");
            let got: Vec<_> = words
                .iter()
                .map(|(t, r)| (*t, r.location, r.length))
                .collect();
            assert_eq!(got, [("BALANCE", 2, 7), ("248.00", 10, 6), ("é𝄞x", 18, 4)]);
        }

        #[test]
        fn boxes_flip_to_top_left_and_map_through_the_crop() {
            let crop = Region {
                x: 0.5,
                y: 0.25,
                width: 0.5,
                height: 0.5,
            };
            let rect = CGRect::new(
                objc2_core_foundation::CGPoint::new(0.2, 0.6),
                objc2_core_foundation::CGSize::new(0.4, 0.2),
            );
            let r = to_frame(rect, crop).unwrap();
            for (got, want) in [(r.x, 0.6), (r.y, 0.35), (r.width, 0.2), (r.height, 0.1)] {
                assert!((got - want).abs() < 1e-9, "{r:?}");
            }
            assert!(r.validate().is_ok());
        }
    }
}

/// Tesseract, run as the `tesseract` CLI found on PATH. It is an optional runtime
/// dependency: without it, OCR reports unavailable and everything else works.
#[cfg(all(feature = "native", not(any(windows, target_os = "macos"))))]
mod tesseract {
    use super::{MAX_TEXT_BYTES, MAX_WORDS, TextReading, TextWord};
    use crate::{Region, control::Control};
    use std::{
        io::{ErrorKind, Read, Write},
        process::{Command, Stdio},
        thread,
        time::Duration,
    };

    const LANGUAGE: &str = "eng";

    pub(super) fn read(
        pixels: &[u8],
        width: u32,
        height: u32,
        source_region: Region,
        control: &Control,
    ) -> anyhow::Result<TextReading> {
        let image = image::RgbImage::from_raw(width, height, pixels.to_vec())
            .ok_or_else(|| anyhow::anyhow!("OCR pixels do not match their dimensions"))?;
        // Tesseract misses small UI text at screen resolution; doubling images up to
        // 1024px (so at most 2048px) recovers it. Boxes are normalized, so scale cancels.
        let image = if width.max(height) <= 1024 {
            image::imageops::resize(
                &image,
                width * 2,
                height * 2,
                image::imageops::FilterType::CatmullRom,
            )
        } else {
            image
        };
        let (w, h) = image.dimensions();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        ppm.extend_from_slice(image.as_raw());
        control.check()?;
        let mut child = match Command::new("tesseract")
            .args(["stdin", "stdout", "-l", LANGUAGE, "--psm", "3", "tsv"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(unavailable(
                    "tesseract not found on PATH; install tesseract-ocr".into(),
                ));
            }
            Err(e) => return Ok(unavailable(format!("could not start tesseract: {e}"))),
        };
        let (mut stdin, mut stdout, mut stderr) = (
            child.stdin.take().expect("piped"),
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        );
        let (status, tsv, errors) = thread::scope(|scope| {
            // Pipes are drained on their own threads so a full buffer cannot stall the child.
            scope.spawn(move || {
                let _ = stdin.write_all(&ppm);
            });
            let out = scope.spawn(move || {
                let mut text = String::new();
                stdout.read_to_string(&mut text).map(|_| text)
            });
            let err = scope.spawn(move || {
                let mut text = String::new();
                let _ = stderr.read_to_string(&mut text);
                text
            });
            let status = loop {
                if let Err(e) = control.check() {
                    // Killing closes the pipes, so the reader threads finish.
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(e);
                }
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(e.into());
                    }
                }
            };
            (
                status,
                out.join().expect("tesseract stdout reader"),
                err.join().expect("tesseract stderr reader"),
            )
        });
        let status = status?;
        if !status.success() {
            let detail = errors.lines().last().unwrap_or("").trim();
            return Ok(unavailable(format!(
                "tesseract failed ({status}){}{detail}",
                if detail.is_empty() { "" } else { ": " }
            )));
        }
        let (words, truncated) = parse_tsv(&tsv?, w, h, source_region);
        Ok(TextReading {
            status: "recognized_unverified".into(),
            language: Some(LANGUAGE.into()),
            words,
            truncated,
        })
    }

    fn unavailable(reason: String) -> TextReading {
        TextReading {
            status: format!("unavailable: {reason}"),
            language: None,
            words: Vec::new(),
            truncated: false,
        }
    }

    /// Word rows (level 5) of Tesseract's TSV, in pixels of the `width`x`height`
    /// image it read, mapped to full-frame regions through the crop.
    fn parse_tsv(
        tsv: &str,
        width: u32,
        height: u32,
        source_region: Region,
    ) -> (Vec<TextWord>, bool) {
        let (width, height) = (f64::from(width), f64::from(height));
        let mut words = Vec::new();
        let mut bytes = 0;
        for row in tsv.lines().skip(1) {
            let cols: Vec<&str> = row.splitn(12, '\t').collect();
            let [level, .., left, top, w, h, conf, text] = cols[..] else {
                continue;
            };
            let text = text.trim();
            let number = |s: &str| s.trim().parse::<f64>().ok();
            let (Some(left), Some(top), Some(w), Some(h), Some(conf)) = (
                number(left),
                number(top),
                number(w),
                number(h),
                number(conf),
            ) else {
                continue;
            };
            if level != "5" || text.is_empty() || conf < 0.0 {
                continue;
            }
            if words.len() >= MAX_WORDS || bytes + text.len() > MAX_TEXT_BYTES {
                return (words, true);
            }
            let x0 = (left / width).clamp(0.0, 1.0);
            let y0 = (top / height).clamp(0.0, 1.0);
            let x1 = ((left + w) / width).clamp(0.0, 1.0);
            let y1 = ((top + h) / height).clamp(0.0, 1.0);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            bytes += text.len();
            words.push(TextWord {
                text: text.to_owned(),
                region: Region {
                    x: source_region.x + x0 * source_region.width,
                    y: source_region.y + y0 * source_region.height,
                    width: (x1 - x0) * source_region.width,
                    height: (y1 - y0) * source_region.height,
                },
            });
        }
        (words, false)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const TSV: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
            1\t1\t0\t0\t0\t0\t0\t0\t400\t200\t-1\t\n\
            4\t1\t1\t1\t1\t0\t40\t20\t200\t40\t-1\t\n\
            5\t1\t1\t1\t1\t1\t40\t20\t120\t40\t91.5\tBALANCE\n\
            5\t1\t1\t1\t1\t2\t180\t20\t60\t40\t88\t248.00\n\
            5\t1\t1\t1\t1\t3\t250\t20\t10\t40\t95\t \n";

        #[test]
        fn word_rows_map_through_the_crop() {
            let crop = Region {
                x: 0.5,
                y: 0.5,
                width: 0.5,
                height: 0.5,
            };
            let (words, truncated) = parse_tsv(TSV, 400, 200, crop);
            assert!(!truncated);
            let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
            assert_eq!(texts, ["BALANCE", "248.00"]);
            let r = words[0].region;
            for (got, want) in [(r.x, 0.55), (r.y, 0.55), (r.width, 0.15), (r.height, 0.1)] {
                assert!((got - want).abs() < 1e-9, "{r:?}");
            }
            assert!(words.iter().all(|w| w.region.validate().is_ok()));
        }

        #[test]
        fn word_limit_truncates() {
            let mut tsv = String::from("header\n");
            for _ in 0..=MAX_WORDS {
                tsv.push_str("5\t1\t1\t1\t1\t1\t0\t0\t10\t10\t90\tw\n");
            }
            let full = Region {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            };
            let (words, truncated) = parse_tsv(&tsv, 100, 100, full);
            assert_eq!((words.len(), truncated), (MAX_WORDS, true));
        }
    }
}
