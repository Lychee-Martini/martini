use crate::converter::{
    ConversionResult, ConvertOptions, EncodedFile, Format, OutputFileMetadata, image_conv,
};
use crate::error::MartiniError;
use image::{DynamicImage, RgbaImage};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

#[derive(Debug, Clone)]
pub struct ClipboardImageData {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum ClipboardReadError {
    ContentNotAvailable,
    BackendUnavailable(String),
}

pub trait ClipboardProvider {
    fn read_image(&mut self) -> Result<ClipboardImageData, ClipboardReadError>;
    fn read_file_list(&mut self) -> Result<Vec<PathBuf>, ClipboardReadError>;
}

pub struct SystemClipboard {
    clipboard: Result<arboard::Clipboard, String>,
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClipboard {
    pub fn new() -> Self {
        Self {
            clipboard: arboard::Clipboard::new().map_err(|e| e.to_string()),
        }
    }

    fn map_arboard_error(err: arboard::Error) -> ClipboardReadError {
        match err {
            arboard::Error::ContentNotAvailable => ClipboardReadError::ContentNotAvailable,
            other => ClipboardReadError::BackendUnavailable(other.to_string()),
        }
    }
}

impl ClipboardProvider for SystemClipboard {
    fn read_image(&mut self) -> Result<ClipboardImageData, ClipboardReadError> {
        let cb = self
            .clipboard
            .as_mut()
            .map_err(|e| ClipboardReadError::BackendUnavailable(e.clone()))?;
        let img = cb.get_image().map_err(Self::map_arboard_error)?;
        Ok(ClipboardImageData {
            width: img.width,
            height: img.height,
            bytes: img.bytes.into_owned(),
        })
    }

    fn read_file_list(&mut self) -> Result<Vec<PathBuf>, ClipboardReadError> {
        let cb = self
            .clipboard
            .as_mut()
            .map_err(|e| ClipboardReadError::BackendUnavailable(e.clone()))?;
        cb.get().file_list().map_err(Self::map_arboard_error)
    }
}

#[derive(Debug, Clone)]
pub enum ClipboardInput {
    Bitmap(DynamicImage),
    ImageFile {
        path: PathBuf,
        format: Format,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub struct ClipboardConvertRequest {
    pub to: Option<String>,
    pub output: Option<PathBuf>,
    pub json: bool,
    pub base_options: ConvertOptions,
    pub stem_override: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ClipboardConvertOutcome {
    WrittenToStdout,
    WrittenFiles(ConversionResult),
}

pub fn is_stdout_path(path: &Path) -> bool {
    path.as_os_str() == "-"
}

pub fn default_clipboard_stem() -> String {
    chrono::Local::now()
        .format("clipboard_%Y%m%d_%H%M%S")
        .to_string()
}

fn is_directory_hint(path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    let s = path.to_string_lossy();
    s.ends_with('/') || s.ends_with('\\')
}

/// Reads an image from the system clipboard: raw bitmap pixels first, falling back
/// to a single copied image file path when no bitmap is present.
pub fn read_clipboard_input(
    provider: &mut dyn ClipboardProvider,
) -> Result<ClipboardInput, MartiniError> {
    let mut backend_err: Option<String> = None;

    match provider.read_image() {
        Ok(img) => {
            if img.width == 0 || img.height == 0 {
                return Err(MartiniError::InvalidInputData {
                    reason: "Clipboard image has zero width or height.".to_string(),
                });
            }
            let expected_len = img
                .width
                .checked_mul(img.height)
                .and_then(|px| px.checked_mul(4))
                .ok_or_else(|| MartiniError::InvalidInputData {
                    reason: "Clipboard image dimensions overflowed.".to_string(),
                })?;
            if img.bytes.len() != expected_len {
                return Err(MartiniError::InvalidInputData {
                    reason: format!(
                        "Clipboard image byte length {} does not match {}x{} RGBA8 ({} bytes).",
                        img.bytes.len(),
                        img.width,
                        img.height,
                        expected_len
                    ),
                });
            }
            let rgba = RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes)
                .ok_or_else(|| MartiniError::InvalidInputData {
                    reason: "Failed to construct RGBA image buffer from clipboard bytes."
                        .to_string(),
                })?;
            return Ok(ClipboardInput::Bitmap(DynamicImage::ImageRgba8(rgba)));
        }
        Err(ClipboardReadError::ContentNotAvailable) => {}
        Err(ClipboardReadError::BackendUnavailable(msg)) => {
            backend_err = Some(msg);
        }
    }

    match provider.read_file_list() {
        Ok(files) if !files.is_empty() => {
            if files.len() > 1 {
                return Err(MartiniError::InvalidInputData {
                    reason: "Clipboard contains multiple files; copy a single image file or image bitmap instead.".to_string(),
                });
            }
            let path = &files[0];
            if !path.exists() {
                return Err(MartiniError::InputFileNotFound {
                    path: path.to_string_lossy().to_string(),
                });
            }
            if !path.is_file() {
                return Err(MartiniError::InvalidInputData {
                    reason: format!("Clipboard path '{}' is not a file.", path.display()),
                });
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            let fmt = Format::from_str(&ext).map_err(|_| MartiniError::InvalidInputData {
                reason: format!(
                    "Clipboard file '{}' is not a supported image format.",
                    path.display()
                ),
            })?;
            if !fmt.is_image_input() {
                return Err(MartiniError::InvalidInputData {
                    reason: format!(
                        "Clipboard file '{}' ({}) is not a supported image format.",
                        path.display(),
                        fmt
                    ),
                });
            }
            let bytes = fs::read(path)?;
            if bytes.is_empty() {
                return Err(MartiniError::InvalidInputData {
                    reason: format!("Clipboard image file '{}' is empty.", path.display()),
                });
            }
            return Ok(ClipboardInput::ImageFile {
                path: path.clone(),
                format: fmt,
                bytes,
            });
        }
        Ok(_) | Err(ClipboardReadError::ContentNotAvailable) => {}
        Err(ClipboardReadError::BackendUnavailable(msg)) => {
            if backend_err.is_none() {
                backend_err = Some(msg);
            }
        }
    }

    if let Some(reason) = backend_err {
        return Err(MartiniError::ClipboardError { reason });
    }

    Err(MartiniError::InvalidInputData {
        reason: "Clipboard does not contain an image or supported image file.".to_string(),
    })
}

pub fn resolve_clipboard_targets(
    to: Option<&str>,
    output: Option<&Path>,
    package: bool,
) -> Result<Vec<Format>, MartiniError> {
    if let Some(t) = to {
        if t.eq_ignore_ascii_case("both") {
            return Ok(vec![Format::Webp, Format::Avif]);
        }
        let fmt = Format::from_str(t).map_err(|_| MartiniError::UnsupportedConversion {
            from: "clipboard".to_string(),
            to: t.to_string(),
        })?;
        if !fmt.is_image_output() {
            return Err(MartiniError::UnsupportedConversion {
                from: "clipboard".to_string(),
                to: t.to_string(),
            });
        }
        return Ok(vec![fmt]);
    }

    if let Some(out) = output
        && !is_stdout_path(out)
        && !is_directory_hint(out)
        && let Some(ext) = out.extension().and_then(|e| e.to_str())
    {
        let ext_lower = ext.to_lowercase();
        let fmt = if ext_lower == "ico" || ext_lower == "html" {
            Format::Favicon
        } else {
            Format::from_str(&ext_lower).map_err(|_| MartiniError::UnsupportedConversion {
                from: "clipboard".to_string(),
                to: ext_lower.clone(),
            })?
        };
        if !fmt.is_image_output() {
            return Err(MartiniError::UnsupportedConversion {
                from: "clipboard".to_string(),
                to: ext_lower,
            });
        }
        return Ok(vec![fmt]);
    }

    if package {
        Ok(vec![Format::Favicon])
    } else {
        Ok(vec![Format::Webp])
    }
}

fn encode_clipboard_input(
    input: &ClipboardInput,
    target_fmt: Format,
    options: &ConvertOptions,
) -> Result<Vec<EncodedFile>, MartiniError> {
    match input {
        ClipboardInput::Bitmap(img) => image_conv::convert_dynamic_image_to_encoded_files(
            Format::Clipboard,
            target_fmt,
            img.clone(),
            options,
        ),
        ClipboardInput::ImageFile { format, bytes, .. } => {
            image_conv::convert_image_to_encoded_files(*format, target_fmt, bytes, options)
        }
    }
}

/// Reads an image from `provider` and writes the converted output either to `stdout_writer`
/// (when `output` is `'-'`) or to disk. Never deletes any source file.
pub fn convert_from_clipboard(
    provider: &mut dyn ClipboardProvider,
    req: &ClipboardConvertRequest,
    stdout_writer: &mut dyn Write,
) -> Result<ClipboardConvertOutcome, MartiniError> {
    let targets = resolve_clipboard_targets(
        req.to.as_deref(),
        req.output.as_deref(),
        req.base_options.package,
    )?;
    let to_stdout = req.output.as_deref().is_some_and(is_stdout_path);

    if to_stdout {
        if targets.len() > 1 {
            return Err(MartiniError::InvalidInputData {
                reason: "Cannot write multiple formats (--to both) to stdout ('-').".to_string(),
            });
        }
        if req.base_options.package && targets[0] == Format::Favicon {
            return Err(MartiniError::InvalidInputData {
                reason: "Cannot write a multi-file favicon package (--package) to stdout ('-')."
                    .to_string(),
            });
        }
        if req.json {
            return Err(MartiniError::InvalidInputData {
                reason: "Cannot combine --json with stdout binary output ('-o -').".to_string(),
            });
        }
    }

    let input = read_clipboard_input(provider)?;

    if to_stdout {
        let options = ConvertOptions {
            output_path: PathBuf::from("-"),
            ..req.base_options.clone()
        };
        let encoded_files = encode_clipboard_input(&input, targets[0], &options)?;
        let file = encoded_files
            .into_iter()
            .next()
            .ok_or_else(|| MartiniError::Rendering("Encoder produced no output".to_string()))?;
        stdout_writer.write_all(&file.bytes)?;
        stdout_writer.flush()?;
        return Ok(ClipboardConvertOutcome::WrittenToStdout);
    }

    let stem = req
        .stem_override
        .clone()
        .unwrap_or_else(default_clipboard_stem);
    let mut output_files = Vec::new();

    for target_fmt in &targets {
        let ext = if *target_fmt == Format::Favicon {
            "ico".to_string()
        } else {
            target_fmt.to_string()
        };

        let is_favicon_package = req.base_options.package && *target_fmt == Format::Favicon;

        let out_path = match &req.output {
            Some(out) if is_directory_hint(out) => {
                if is_favicon_package {
                    out.clone()
                } else {
                    out.join(format!("{}.{}", stem, ext))
                }
            }
            Some(out) if targets.len() > 1 => out.with_extension(&ext),
            Some(out) => out.clone(),
            None => {
                if is_favicon_package {
                    PathBuf::from(format!("{}_favicon", stem))
                } else {
                    PathBuf::from(format!("{}.{}", stem, ext))
                }
            }
        };

        if !is_favicon_package && out_path.exists() && !req.base_options.overwrite {
            let size = out_path.metadata().map(|m| m.len()).unwrap_or(0);
            output_files.push(OutputFileMetadata {
                path: out_path.to_string_lossy().to_string(),
                size_bytes: size,
                description: "Skipped (already exists)".to_string(),
            });
            continue;
        }

        let options = ConvertOptions {
            output_path: out_path,
            ..req.base_options.clone()
        };

        let encoded_files = encode_clipboard_input(&input, *target_fmt, &options)?;
        for file in encoded_files {
            if let Some(parent) = file.path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            fs::write(&file.path, &file.bytes)?;
            output_files.push(OutputFileMetadata {
                path: file.path.to_string_lossy().to_string(),
                size_bytes: file.bytes.len() as u64,
                description: file.description,
            });
        }
    }

    Ok(ClipboardConvertOutcome::WrittenFiles(ConversionResult {
        from: Format::Clipboard,
        to: targets[0],
        output_files,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    struct MockClipboard {
        image: Result<ClipboardImageData, ClipboardReadError>,
        files: Result<Vec<PathBuf>, ClipboardReadError>,
    }

    impl MockClipboard {
        fn with_rgba_image(width: usize, height: usize) -> Self {
            let mut bytes = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                for x in 0..width {
                    bytes.push(((x * 32) % 256) as u8);
                    bytes.push(((y * 32) % 256) as u8);
                    bytes.push(180);
                    bytes.push(200); // semi-transparent alpha to verify RGBA handling
                }
            }
            Self {
                image: Ok(ClipboardImageData {
                    width,
                    height,
                    bytes,
                }),
                files: Err(ClipboardReadError::ContentNotAvailable),
            }
        }

        fn with_files(files: Vec<PathBuf>) -> Self {
            Self {
                image: Err(ClipboardReadError::ContentNotAvailable),
                files: Ok(files),
            }
        }

        fn empty() -> Self {
            Self {
                image: Err(ClipboardReadError::ContentNotAvailable),
                files: Err(ClipboardReadError::ContentNotAvailable),
            }
        }
    }

    impl ClipboardProvider for MockClipboard {
        fn read_image(&mut self) -> Result<ClipboardImageData, ClipboardReadError> {
            match &self.image {
                Ok(img) => Ok(img.clone()),
                Err(ClipboardReadError::ContentNotAvailable) => {
                    Err(ClipboardReadError::ContentNotAvailable)
                }
                Err(ClipboardReadError::BackendUnavailable(s)) => {
                    Err(ClipboardReadError::BackendUnavailable(s.clone()))
                }
            }
        }

        fn read_file_list(&mut self) -> Result<Vec<PathBuf>, ClipboardReadError> {
            match &self.files {
                Ok(f) => Ok(f.clone()),
                Err(ClipboardReadError::ContentNotAvailable) => {
                    Err(ClipboardReadError::ContentNotAvailable)
                }
                Err(ClipboardReadError::BackendUnavailable(s)) => {
                    Err(ClipboardReadError::BackendUnavailable(s.clone()))
                }
            }
        }
    }

    #[test]
    fn test_bitmap_to_all_supported_image_formats() {
        let dir = tempdir().unwrap();
        let formats = [
            ("webp", "out.webp"),
            ("avif", "out.avif"),
            ("png", "out.png"),
            ("jpg", "out.jpg"),
            ("bmp", "out.bmp"),
            ("tiff", "out.tiff"),
            ("qoi", "out.qoi"),
            ("favicon", "out.ico"),
        ];

        for (fmt, name) in formats {
            let mut mock = MockClipboard::with_rgba_image(16, 16);
            let out_path = dir.path().join(name);
            let req = ClipboardConvertRequest {
                to: Some(fmt.to_string()),
                output: Some(out_path.clone()),
                json: false,
                base_options: ConvertOptions::default(),
                stem_override: Some("test_clip".to_string()),
            };
            let mut stdout_buf = Vec::new();
            let outcome = convert_from_clipboard(&mut mock, &req, &mut stdout_buf).unwrap();
            assert!(stdout_buf.is_empty());
            match outcome {
                ClipboardConvertOutcome::WrittenFiles(res) => {
                    assert_eq!(res.from, Format::Clipboard);
                    assert_eq!(res.output_files.len(), 1);
                    assert!(out_path.exists(), "Missing output for {}", fmt);
                    assert!(fs::metadata(&out_path).unwrap().len() > 0);
                }
                ClipboardConvertOutcome::WrittenToStdout => panic!("Unexpected stdout outcome"),
            }
        }
    }

    #[test]
    fn test_bitmap_to_both_and_directory_auto_naming() {
        let dir = tempdir().unwrap();
        let mut mock = MockClipboard::with_rgba_image(16, 16);
        let req = ClipboardConvertRequest {
            to: Some("both".to_string()),
            output: Some(dir.path().to_path_buf()),
            json: false,
            base_options: ConvertOptions::default(),
            stem_override: Some("clipboard_20261230_214500".to_string()),
        };
        let mut stdout_buf = Vec::new();
        let outcome = convert_from_clipboard(&mut mock, &req, &mut stdout_buf).unwrap();
        match outcome {
            ClipboardConvertOutcome::WrittenFiles(res) => {
                assert_eq!(res.output_files.len(), 2);
                assert!(dir.path().join("clipboard_20261230_214500.webp").exists());
                assert!(dir.path().join("clipboard_20261230_214500.avif").exists());
            }
            ClipboardConvertOutcome::WrittenToStdout => panic!("Unexpected stdout outcome"),
        }
    }

    #[test]
    fn test_bitmap_resize_and_lossless() {
        let dir = tempdir().unwrap();
        let out_path = dir.path().join("resized.webp");
        let mut mock = MockClipboard::with_rgba_image(32, 16);
        let req = ClipboardConvertRequest {
            to: None,
            output: Some(out_path.clone()),
            json: false,
            base_options: ConvertOptions {
                width: Some(16),
                lossless: true,
                ..Default::default()
            },
            stem_override: None,
        };
        let mut stdout_buf = Vec::new();
        convert_from_clipboard(&mut mock, &req, &mut stdout_buf).unwrap();
        let decoded = image::open(&out_path).unwrap();
        assert_eq!(decoded.width(), 16);
        assert_eq!(decoded.height(), 8);
    }

    #[test]
    fn test_file_list_fallback_png_and_svg() {
        let dir = tempdir().unwrap();
        let svg_out = dir.path().join("from_svg.webp");
        let mut mock_svg =
            MockClipboard::with_files(vec![PathBuf::from("tests/fixtures/sample.svg")]);
        let req_svg = ClipboardConvertRequest {
            to: None,
            output: Some(svg_out.clone()),
            json: false,
            base_options: ConvertOptions::default(),
            stem_override: None,
        };
        let mut stdout_buf = Vec::new();
        convert_from_clipboard(&mut mock_svg, &req_svg, &mut stdout_buf).unwrap();
        assert!(svg_out.exists());

        // Also test PNG file fallback
        let png_src = dir.path().join("src.png");
        let img = DynamicImage::new_rgba8(8, 8);
        img.save(&png_src).unwrap();
        let avif_out = dir.path().join("from_png.avif");
        let mut mock_png = MockClipboard::with_files(vec![png_src.clone()]);
        let req_png = ClipboardConvertRequest {
            to: Some("avif".to_string()),
            output: Some(avif_out.clone()),
            json: false,
            base_options: ConvertOptions::default(),
            stem_override: None,
        };
        convert_from_clipboard(&mut mock_png, &req_png, &mut stdout_buf).unwrap();
        assert!(avif_out.exists());
        assert!(
            png_src.exists(),
            "Clipboard source file must never be deleted"
        );
    }

    #[test]
    fn test_stdout_piping_webp_and_avif_magic_bytes() {
        // Default target when -o - without --to is webp
        let mut mock = MockClipboard::with_rgba_image(12, 12);
        let req_webp = ClipboardConvertRequest {
            to: None,
            output: Some(PathBuf::from("-")),
            json: false,
            base_options: ConvertOptions::default(),
            stem_override: None,
        };
        let mut webp_bytes = Vec::new();
        let outcome = convert_from_clipboard(&mut mock, &req_webp, &mut webp_bytes).unwrap();
        assert!(matches!(outcome, ClipboardConvertOutcome::WrittenToStdout));
        assert!(webp_bytes.starts_with(b"RIFF"));
        assert_eq!(&webp_bytes[8..12], b"WEBP");

        // Explicit --to avif with -o -
        let req_avif = ClipboardConvertRequest {
            to: Some("avif".to_string()),
            output: Some(PathBuf::from("-")),
            json: false,
            base_options: ConvertOptions::default(),
            stem_override: None,
        };
        let mut avif_bytes = Vec::new();
        convert_from_clipboard(&mut mock, &req_avif, &mut avif_bytes).unwrap();
        assert!(avif_bytes.len() > 12);
        assert_eq!(&avif_bytes[4..8], b"ftyp");
    }

    #[test]
    fn test_error_cases() {
        let dir = tempdir().unwrap();

        // Empty clipboard
        let mut empty = MockClipboard::empty();
        let req = ClipboardConvertRequest {
            to: Some("webp".to_string()),
            output: Some(dir.path().join("x.webp")),
            json: false,
            base_options: ConvertOptions::default(),
            stem_override: None,
        };
        assert!(matches!(
            convert_from_clipboard(&mut empty, &req, &mut Vec::new()),
            Err(MartiniError::InvalidInputData { .. })
        ));

        // Multiple files in clipboard
        let mut multi =
            MockClipboard::with_files(vec![PathBuf::from("a.png"), PathBuf::from("b.png")]);
        assert!(matches!(
            convert_from_clipboard(&mut multi, &req, &mut Vec::new()),
            Err(MartiniError::InvalidInputData { .. })
        ));

        // Non-image file in clipboard
        let txt_path = dir.path().join("notes.txt");
        fs::write(&txt_path, "hello").unwrap();
        let mut non_img = MockClipboard::with_files(vec![txt_path]);
        assert!(matches!(
            convert_from_clipboard(&mut non_img, &req, &mut Vec::new()),
            Err(MartiniError::InvalidInputData { .. })
        ));

        // Backend unavailable
        let mut unavail = MockClipboard {
            image: Err(ClipboardReadError::BackendUnavailable("no display".into())),
            files: Err(ClipboardReadError::BackendUnavailable("no display".into())),
        };
        assert!(matches!(
            convert_from_clipboard(&mut unavail, &req, &mut Vec::new()),
            Err(MartiniError::ClipboardError { .. })
        ));

        // Invalid stdout combinations
        let mut mock = MockClipboard::with_rgba_image(8, 8);
        for (to, pkg, json) in [
            (Some("both"), false, false),
            (Some("favicon"), true, false),
            (Some("webp"), false, true),
        ] {
            let bad_req = ClipboardConvertRequest {
                to: to.map(str::to_string),
                output: Some(PathBuf::from("-")),
                json,
                base_options: ConvertOptions {
                    package: pkg,
                    ..Default::default()
                },
                stem_override: None,
            };
            assert!(matches!(
                convert_from_clipboard(&mut mock, &bad_req, &mut Vec::new()),
                Err(MartiniError::InvalidInputData { .. })
            ));
        }
    }
}
