//! Reads the text that is visible in a window, with on-device OCR.
//!
//! The pixels never leave this machine. Only the text goes to the orchestrator,
//! where the usual masking runs before anything reaches the LLM.
//!
//! The module captures the window rectangle from the composited desktop (so
//! Chrome and Excel render correctly), then hands the bitmap to the Windows
//! OCR engine (`Windows.Media.Ocr`). No screenshot is written to disk.

/// Upper bound on the text we keep. A model does not need a whole inbox.
pub const MAX_SCREEN_CHARS: usize = 8_000;

/// What one read of a window gives back.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub window_title: String,
    /// OCR text, one line per recognised line, trimmed and capped.
    pub text: String,
    /// Words with their position on screen, used by click-by-text.
    pub words: Vec<WordBox>,
    pub width: u32,
    pub height: u32,
    pub elapsed_ms: u128,
}

/// One recognised word and where it sits on the desktop, in screen pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct WordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl WordBox {
    pub fn center(&self) -> (i32, i32) {
        (
            (self.x + self.width / 2.0).round() as i32,
            (self.y + self.height / 2.0).round() as i32,
        )
    }
}

/// Read `window_hint` (a title substring) or the window the user is looking at.
pub fn read(window_hint: Option<&str>) -> Result<Reading, String> {
    platform::read(window_hint)
}

/// Find `needle` in the window's visible text and return the screen position
/// of its centre. Used to click a link in a browser that exposes no
/// accessibility document.
pub fn find_text(window_hint: Option<&str>, needle: &str) -> Result<Option<(i32, i32)>, String> {
    let reading = read(window_hint)?;
    Ok(find_in_words(&reading.words, needle))
}

/// Pure matching helper, kept separate so it can be tested without a screen.
pub fn find_in_words(words: &[WordBox], needle: &str) -> Option<(i32, i32)> {
    let needle = needle
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let needle_parts: Vec<&str> = needle.split(' ').collect();
    let lower: Vec<String> = words.iter().map(|word| word.text.to_lowercase()).collect();

    // Prefer a contiguous run of words that matches the whole phrase.
    if needle_parts.len() > 1 {
        for start in 0..lower.len() {
            if start + needle_parts.len() > lower.len() {
                break;
            }
            if lower[start..start + needle_parts.len()] == needle_parts[..] {
                return Some(union_center(&words[start..start + needle_parts.len()]));
            }
        }
    }

    // Otherwise click the closest single word that contains the needle.
    let mut best: Option<(usize, &WordBox)> = None;
    for (index, word) in words.iter().enumerate() {
        let text = lower[index].trim_matches(|c: char| !c.is_alphanumeric());
        if text.is_empty() {
            continue;
        }
        let rank = if text == needle {
            0
        } else if text.starts_with(&needle) {
            1
        } else if text.contains(&needle) {
            2
        } else if needle.contains(text) && text.len() >= 3 {
            3
        } else {
            continue;
        };
        if best.map(|(rank_best, _)| rank < rank_best).unwrap_or(true) {
            best = Some((rank, word));
        }
    }
    best.map(|(_, word)| word.center())
}

fn union_center(words: &[WordBox]) -> (i32, i32) {
    let left = words.iter().map(|word| word.x).fold(f32::MAX, f32::min);
    let top = words.iter().map(|word| word.y).fold(f32::MAX, f32::min);
    let right = words
        .iter()
        .map(|word| word.x + word.width)
        .fold(f32::MIN, f32::max);
    let bottom = words
        .iter()
        .map(|word| word.y + word.height)
        .fold(f32::MIN, f32::max);
    (((left + right) / 2.0).round() as i32, ((top + bottom) / 2.0).round() as i32)
}

/// Normalise OCR output: one line per line, single spaces, no blank lines,
/// at most `max_chars` characters.
pub fn clean_ocr_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    if out.chars().count() <= max_chars {
        return out;
    }
    let mut cut: String = out.chars().take(max_chars).collect();
    cut.push('…');
    cut
}

#[cfg(not(windows))]
mod platform {
    use super::Reading;

    pub fn read(_window_hint: Option<&str>) -> Result<Reading, String> {
        Err("reading the screen is only supported on Windows".to_string())
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::null_mut;
    use std::time::Instant;

    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT,
        DIB_RGB_COLORS, SRCCOPY,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    /// `PW_RENDERFULLCONTENT`: ask DWM for the full window surface.
    const PW_RENDERFULLCONTENT: u32 = 2;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible,
    };

    use super::{clean_ocr_text, Reading, MAX_SCREEN_CHARS};

    /// Largest area we accept, in pixels. A 4K screen is 8.3 M pixels.
    const MAX_PIXELS: u64 = 12_000_000;

    pub fn read(window_hint: Option<&str>) -> Result<Reading, String> {
        let started = Instant::now();
        let hint = window_hint.map(str::trim).filter(|value| !value.is_empty());
        let (hwnd, title) = find_window(hint)?;
        if unsafe { IsIconic(hwnd) } != 0 {
            return Err(format!("'{}' is minimized", trim_title(&title)));
        }
        let rect = window_rect(hwnd);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return Err(format!("'{}' has no visible area", trim_title(&title)));
        }
        let pixels = u64::from(width as u32) * u64::from(height as u32);
        if pixels > MAX_PIXELS {
            return Err("the window is too large to read".to_string());
        }

        let (width, height, bgra) = capture(hwnd, rect)?;
        let (raw, mut words) = ocr(width, height, &bgra)?;
        // OCR coordinates are relative to the captured frame; clicks need
        // desktop coordinates.
        for word in &mut words {
            word.x += rect.left as f32;
            word.y += rect.top as f32;
        }
        Ok(Reading {
            window_title: title,
            text: clean_ocr_text(&raw, MAX_SCREEN_CHARS),
            words,
            width,
            height,
            elapsed_ms: started.elapsed().as_millis(),
        })
    }

    fn trim_title(title: &str) -> String {
        let mut result: String = title.chars().take(40).collect();
        if title.chars().count() > 40 {
            result.push('…');
        }
        result
    }

    struct Search<'a> {
        hint: Option<&'a str>,
        own_pid: u32,
        found: Option<(HWND, String)>,
    }

    unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = &mut *(lparam as *mut Search<'_>);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == search.own_pid {
            return 1;
        }
        let title = window_title(hwnd);
        if title.trim().is_empty() {
            return 1;
        }
        if let Some(hint) = search.hint {
            if !title.to_lowercase().contains(&hint.to_lowercase()) {
                return 1;
            }
        }
        search.found = Some((hwnd, title));
        0
    }

    /// The named window, or the topmost window that Island does not own.
    fn find_window(hint: Option<&str>) -> Result<(HWND, String), String> {
        let own_pid = unsafe { GetCurrentProcessId() };
        if hint.is_none() {
            let foreground = unsafe { GetForegroundWindow() };
            if !foreground.is_null() {
                let title = window_title(foreground);
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
                if pid != own_pid && !title.trim().is_empty() {
                    return Ok((foreground, title));
                }
            }
        }
        let mut search = Search {
            hint,
            own_pid,
            found: None,
        };
        unsafe {
            EnumWindows(Some(enum_window), &mut search as *mut Search<'_> as LPARAM);
        }
        search.found.ok_or_else(|| match hint {
            Some(hint) => format!("no visible window matches '{hint}'"),
            None => "no visible window to read".to_string(),
        })
    }

    fn window_title(hwnd: HWND) -> String {
        let mut buffer = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..len as usize])
    }

    /// The visible frame. `GetWindowRect` includes the invisible resize border
    /// on Windows 10 and 11, so prefer the DWM value.
    fn window_rect(hwnd: HWND) -> RECT {
        let mut rect: RECT = unsafe { zeroed() };
        let ok = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                &mut rect as *mut RECT as *mut c_void,
                size_of::<RECT>() as u32,
            )
        };
        if ok != 0 || rect.right <= rect.left || rect.bottom <= rect.top {
            unsafe { GetWindowRect(hwnd, &mut rect) };
        }
        rect
    }

    fn capture(hwnd: HWND, rect: RECT) -> Result<(u32, u32, Vec<u8>), String> {
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return Err("the window has no visible area".to_string());
        }

        // PrintWindow asks the window to paint into our bitmap, so it also works
        // when the window is partly covered. It fails or returns black for some
        // GPU surfaces, so fall back to a copy of the composited screen.
        let mut pixels = render(width, height, |memory| unsafe {
            PrintWindow(hwnd, memory, PW_RENDERFULLCONTENT) != 0
        })?;
        if !is_black(&pixels) {
            mark_opaque(&mut pixels);
            return Ok((width as u32, height as u32, pixels));
        }

        pixels = render(width, height, |memory| unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return false;
            }
            let copied = BitBlt(
                memory,
                0,
                0,
                width,
                height,
                screen,
                rect.left,
                rect.top,
                SRCCOPY | CAPTUREBLT,
            ) != 0;
            ReleaseDC(null_mut(), screen);
            copied
        })?;
        if is_black(&pixels) {
            return Err(
                "the screen is locked, minimized or protected, so it cannot be read".to_string(),
            );
        }
        mark_opaque(&mut pixels);
        Ok((width as u32, height as u32, pixels))
    }

    /// Draw into a 32-bit top-down bitmap and give back the pixels.
    fn render<F>(width: i32, height: i32, draw: F) -> Result<Vec<u8>, String>
    where
        F: FnOnce(*mut c_void) -> bool,
    {
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return Err("could not get the screen".to_string());
            }
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            if memory.is_null() || bitmap.is_null() {
                ReleaseDC(null_mut(), screen);
                return Err("could not create a bitmap".to_string());
            }
            let previous = SelectObject(memory, bitmap);
            let drawn = draw(memory);
            SelectObject(memory, previous);

            let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = 0;
            let lines = GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                pixels.as_mut_ptr() as *mut c_void,
                &mut info,
                DIB_RGB_COLORS,
            );

            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(null_mut(), screen);

            if !drawn || lines == 0 {
                return Err("could not copy the window pixels".to_string());
            }
            Ok(pixels)
        }
    }

    /// A fully black frame means the capture did not reach the window.
    fn is_black(pixels: &[u8]) -> bool {
        // Sample every 997th pixel: enough to catch any content, cheap enough
        // for a 4K frame.
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .step_by(997)
            .all(|pixel| pixel[0] < 8 && pixel[1] < 8 && pixel[2] < 8)
    }

    /// BitBlt and PrintWindow leave alpha at zero. OCR treats that as
    /// transparent, so make every pixel opaque.
    fn mark_opaque(pixels: &mut [u8]) {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }

    fn ocr(width: u32, height: u32, bgra: &[u8]) -> Result<(String, Vec<super::WordBox>), String> {
        // WinRT needs a COM apartment on this thread. The call is cheap and
        // safe to repeat, which matters because the executor runs tools on a
        // blocking pool where each call can land on a different thread.
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
        }

        let writer = DataWriter::new().map_err(|error| format!("OCR setup failed: {error}"))?;
        writer
            .WriteBytes(bgra)
            .map_err(|error| format!("OCR setup failed: {error}"))?;
        let buffer = writer
            .DetachBuffer()
            .map_err(|error| format!("OCR setup failed: {error}"))?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
            BitmapAlphaMode::Ignore,
        )
        .map_err(|error| format!("could not prepare the bitmap for OCR: {error}"))?;
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
            "OCR is not available. Add a language pack in Windows settings.".to_string()
        })?;
        let result = wait(
            engine
                .RecognizeAsync(&bitmap)
                .map_err(|error| format!("OCR failed: {error}"))?,
        )
        .map_err(|error| format!("OCR failed: {error}"))?;

        let lines = result
            .Lines()
            .map_err(|error| format!("OCR failed: {error}"))?;
        let count = lines.Size().unwrap_or(0);
        let mut text = Vec::with_capacity(count as usize);
        let mut boxes = Vec::new();
        for index in 0..count {
            let Ok(line) = lines.GetAt(index) else {
                continue;
            };
            if let Ok(words) = line.Words() {
                let word_count = words.Size().unwrap_or(0);
                let mut parts = Vec::with_capacity(word_count as usize);
                for word_index in 0..word_count {
                    let Ok(word) = words.GetAt(word_index) else {
                        continue;
                    };
                    let value = word.Text().map(|value| value.to_string()).unwrap_or_default();
                    if value.trim().is_empty() {
                        continue;
                    }
                    if let Ok(rect) = word.BoundingRect() {
                        boxes.push(super::WordBox {
                            text: value.clone(),
                            x: rect.X,
                            y: rect.Y,
                            width: rect.Width,
                            height: rect.Height,
                        });
                    }
                    parts.push(value);
                }
                if !parts.is_empty() {
                    text.push(parts.join(" "));
                }
            } else if let Ok(value) = line.Text() {
                text.push(value.to_string());
            }
        }
        if text.is_empty() {
            if let Ok(value) = result.Text() {
                return Ok((value.to_string(), boxes));
            }
        }
        Ok((text.join("\n"), boxes))
    }

    /// Wait for a WinRT async operation without an async runtime. OCR takes a
    /// few hundred milliseconds, so a short sleep costs less than a busy loop.
    fn wait<T>(operation: windows_future::IAsyncOperation<T>) -> windows::core::Result<T>
    where
        T: windows::core::RuntimeType + 'static,
    {
        use std::future::{Future, IntoFuture};
        use std::task::{Context, Poll, Waker};
        let mut future = std::pin::pin!(operation.into_future());
        let mut context = Context::from_waker(Waker::noop());
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(result) => return result,
                Poll::Pending => std::thread::sleep(std::time::Duration::from_millis(2)),
            }
        }
    }

    /// Test-only: capture the window and save it as a 32-bit BMP. BMP needs no
    /// encoder crate, and the dump shows what OCR actually saw.
    #[cfg(test)]
    pub fn dump_to_bmp(hint: Option<&str>, path: &std::path::Path) -> Result<String, String> {
        let (hwnd, title) = find_window(hint)?;
        let rect = window_rect(hwnd);
        let (width, height, pixels) = capture(hwnd, rect)?;
        let size = 54 + pixels.len();
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(width as i32).to_le_bytes());
        out.extend_from_slice(&(height as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
        for _ in 0..4 {
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        // BMP rows go bottom-up.
        let stride = width as usize * 4;
        for row in (0..height as usize).rev() {
            out.extend_from_slice(&pixels[row * stride..(row + 1) * stride]);
        }
        std::fs::write(path, out).map_err(|error| format!("could not write the dump: {error}"))?;
        Ok(title)
    }
}

#[cfg(test)]
mod tests {
    use super::clean_ocr_text;

    #[test]
    fn ocr_text_is_trimmed_and_deduplicated_by_line() {
        let raw = "  Hello   world \r\n\r\n\r\nThis is\tline two  \n";
        assert_eq!(clean_ocr_text(raw, 100), "Hello world\nThis is line two");
    }

    #[test]
    fn ocr_text_is_cut_at_the_character_limit() {
        let raw = "abcdefghijklmnopqrstuvwxyz";
        let cut = clean_ocr_text(raw, 10);
        assert_eq!(cut.chars().count(), 11);
        assert!(cut.ends_with('…'));
        assert!(cut.starts_with("abcdefghij"));
    }

    #[test]
    fn empty_ocr_text_stays_empty() {
        assert_eq!(clean_ocr_text(" \r\n\t ", 100), "");
    }

    #[test]
    #[ignore = "captures the real screen and runs OCR"]
    fn reads_the_window_this_runs_on() {
        let hint = std::env::var("ISLAND_SCREEN_TITLE").ok();
        let reading = super::read(hint.as_deref()).expect("a window to read");
        println!(
            "{}x{} in {} ms: {}",
            reading.width, reading.height, reading.elapsed_ms, reading.window_title
        );
        println!("{}", reading.text.chars().take(400).collect::<String>());
        assert!(reading.width > 0 && reading.height > 0);
    }

    #[test]
    #[ignore = "writes a real window to a BMP"]
    fn dumps_a_window_to_bmp() {
        let path = std::env::var("ISLAND_SCREEN_DUMP").expect("ISLAND_SCREEN_DUMP path");
        let hint = std::env::var("ISLAND_SCREEN_TITLE").ok();
        let title = super::platform::dump_to_bmp(hint.as_deref(), std::path::Path::new(&path))
            .expect("a window to dump");
        println!("wrote {path} for {title}");
    }
}
