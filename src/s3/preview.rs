//! What the S3 browser can show of a file without leaving the app: images,
//! PDF pages (drawn by Core Graphics on macOS) and text.

use std::sync::Arc;

use gpui_kit::{Image, ImageFormat, RenderImage};

/// Read at most this much of a text file.
pub const TEXT_MAX: u64 = 1024 * 1024;
/// Images and PDFs bigger than this are not fetched just to look at them.
pub const VIEW_MAX: u64 = 60 * 1024 * 1024;
/// PDF pages drawn, at most (macOS draws them).
#[cfg(target_os = "macos")]
const PDF_PAGES: usize = 50;
/// A PDF page's width in pixels (crisp at 2x in a ~700pt pane).
#[cfg(target_os = "macos")]
const PDF_WIDTH: f64 = 1400.;

/// What a file is, by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image(ImageFormat),
    Pdf,
    /// Text, with the editor's language for it.
    Text(&'static str),
    /// A ZIP: its list of files is read from the end of it.
    Zip,
    Archive,
    Audio,
    Video,
    Other,
}

pub fn kind_of(name: &str) -> Kind {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => Kind::Image(ImageFormat::Png),
        "jpg" | "jpeg" => Kind::Image(ImageFormat::Jpeg),
        "webp" => Kind::Image(ImageFormat::Webp),
        "gif" => Kind::Image(ImageFormat::Gif),
        "svg" => Kind::Image(ImageFormat::Svg),
        "bmp" => Kind::Image(ImageFormat::Bmp),
        "tif" | "tiff" => Kind::Image(ImageFormat::Tiff),
        "ico" => Kind::Image(ImageFormat::Ico),
        "pdf" => Kind::Pdf,
        "json" | "geojson" | "jsonl" | "ndjson" => Kind::Text("json"),
        "yaml" | "yml" => Kind::Text("yaml"),
        "sql" => Kind::Text("sql"),
        "txt" | "md" | "markdown" | "csv" | "tsv" | "log" | "xml" | "html" | "htm" | "css"
        | "js" | "mjs" | "ts" | "tsx" | "jsx" | "rs" | "go" | "py" | "rb" | "java" | "kt"
        | "swift" | "c" | "h" | "cpp" | "hpp" | "cs" | "php" | "sh" | "bash" | "zsh" | "toml"
        | "ini" | "conf" | "cfg" | "env" | "properties" | "dockerfile" | "gitignore" | "lock"
        | "srt" | "vtt" | "pem" | "crt" => Kind::Text("text"),
        "zip" | "jar" => Kind::Zip,
        "gz" | "tgz" | "tar" | "bz2" | "xz" | "7z" | "rar" | "zst" => Kind::Archive,
        "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" | "opus" => Kind::Audio,
        "mp4" | "mov" | "m4v" | "webm" | "mkv" | "avi" => Kind::Video,
        // Names with no extension that are text by custom.
        _ => match name.to_ascii_lowercase().as_str() {
            "dockerfile" | "makefile" | "readme" | "license" | "procfile" | "gemfile"
            | "caddyfile" | "justfile" => Kind::Text("text"),
            _ => Kind::Other,
        },
    }
}

impl Kind {
    pub fn icon(self) -> gpui_kit::assets::IconName {
        use gpui_kit::assets::IconName as I;
        match self {
            Kind::Image(_) => I::FileImage,
            Kind::Pdf => I::FileText,
            Kind::Text("json" | "yaml" | "sql") => I::FileCode,
            Kind::Text(_) => I::FileText,
            Kind::Archive | Kind::Zip => I::FileArchive,
            Kind::Audio => I::FileMusic,
            Kind::Video => I::ListVideo,
            Kind::Other => I::File,
        }
    }

    /// Shown inside the app.
    pub fn viewable(self) -> bool {
        matches!(self, Kind::Image(_) | Kind::Pdf | Kind::Text(_) | Kind::Zip)
    }

    /// How many bytes to fetch for a preview (`None`: the whole file
    /// must come, and it is too big).
    pub fn fetch_limit(self, size: u64) -> Option<u64> {
        match self {
            Kind::Text(_) => Some(size.min(TEXT_MAX)),
            // (Its list is read in pieces, whatever its size.)
            Kind::Zip => Some(0),
            _ if size <= VIEW_MAX => Some(size),
            _ => None,
        }
    }
}

/// A preview, ready to draw.
pub enum Shown {
    Image(Arc<Image>),
    Pdf {
        pages: Vec<Arc<RenderImage>>,
        /// Pages in the file (more than drawn when it is long).
        total: usize,
    },
    /// The text, and whether the file goes on past it.
    Text(String, bool),
    /// A ZIP's files, and whether the list was cut short.
    Zip(Vec<super::info::ZipEntry>, bool),
}

/// Another way to show a text file than as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rich {
    /// Comma- or tab-separated: a table.
    Table(u8),
    Markdown,
    /// One JSON value: a tree.
    Json,
}

impl Rich {
    pub fn of(name: &str) -> Option<Rich> {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "csv" => Some(Rich::Table(b',')),
            "tsv" => Some(Rich::Table(b'\t')),
            "md" | "markdown" => Some(Rich::Markdown),
            "json" | "geojson" => Some(Rich::Json),
            _ => None,
        }
    }

    /// The name of the toggle that shows it.
    pub fn label(self) -> &'static str {
        match self {
            Rich::Table(_) => "Table",
            Rich::Markdown => "Rendered",
            Rich::Json => "Tree",
        }
    }
}

/// Rows of a CSV (quotes understood), at most `max`.
pub fn parse_table(text: &str, sep: u8, max: usize) -> Vec<Vec<String>> {
    let sep = sep as char;
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    cell.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                _ => cell.push(c),
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => quoted = true,
            c if c == sep => row.push(std::mem::take(&mut cell)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
                if rows.len() >= max {
                    return rows;
                }
            }
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonKind {
    Object,
    Array,
    String,
    Number,
    Bool,
    Null,
}

/// A line of a JSON tree.
#[derive(Clone, Debug, PartialEq)]
pub struct JsonRow {
    /// Where it is (`/items/0/name`); what is opened is kept by this.
    pub path: String,
    pub depth: usize,
    pub key: String,
    /// The value, or for an object or array how many it holds.
    pub value: String,
    pub kind: JsonKind,
    pub open: bool,
}

/// The lines of a JSON tree with the paths in `open` opened, at most
/// `max`.
pub fn json_rows(
    value: &serde_json::Value,
    open: &std::collections::HashSet<String>,
    max: usize,
) -> Vec<JsonRow> {
    fn walk(
        v: &serde_json::Value,
        key: String,
        path: String,
        depth: usize,
        open: &std::collections::HashSet<String>,
        out: &mut Vec<JsonRow>,
        max: usize,
    ) {
        use serde_json::Value as V;
        if out.len() >= max {
            return;
        }
        let (kind, text) = match v {
            V::Object(m) => (JsonKind::Object, format!("{{{}}}", m.len())),
            V::Array(a) => (JsonKind::Array, format!("[{}]", a.len())),
            V::String(s) => (JsonKind::String, format!("\"{s}\"")),
            V::Number(n) => (JsonKind::Number, n.to_string()),
            V::Bool(b) => (JsonKind::Bool, b.to_string()),
            V::Null => (JsonKind::Null, "null".into()),
        };
        let is_open = open.contains(&path);
        out.push(JsonRow {
            path: path.clone(),
            depth,
            key,
            value: text,
            kind,
            open: is_open,
        });
        if !is_open {
            return;
        }
        match v {
            V::Object(m) => {
                for (k, child) in m {
                    walk(
                        child,
                        k.clone(),
                        format!("{path}/{k}"),
                        depth + 1,
                        open,
                        out,
                        max,
                    );
                }
            }
            V::Array(a) => {
                for (i, child) in a.iter().enumerate() {
                    walk(
                        child,
                        i.to_string(),
                        format!("{path}/{i}"),
                        depth + 1,
                        open,
                        out,
                        max,
                    );
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, String::new(), String::new(), 0, open, &mut out, max);
    out
}

/// What a JSON tree opens with: the top and its children.
pub fn json_first_open(value: &serde_json::Value) -> std::collections::HashSet<String> {
    let mut open = std::collections::HashSet::from([String::new()]);
    match value {
        serde_json::Value::Object(m) if m.len() <= 50 => {
            open.extend(m.keys().map(|k| format!("/{k}")));
        }
        _ => {}
    }
    open
}

/// Turn fetched bytes into something to show. Runs off the main thread.
pub fn decode(kind: Kind, bytes: Vec<u8>, size: u64) -> Result<Shown, String> {
    match kind {
        Kind::Image(format) => Ok(Shown::Image(Arc::new(Image::from_bytes(format, bytes)))),
        Kind::Pdf => pdf_pages(&bytes).map(|(pages, total)| Shown::Pdf { pages, total }),
        Kind::Text(_) => {
            let cut = (bytes.len() as u64) < size;
            let mut text = String::from_utf8_lossy(&bytes).into_owned();
            if cut {
                // (Don't end on half a line.)
                if let Some(end) = text.rfind('\n') {
                    text.truncate(end);
                }
            }
            if text.contains('\0') {
                return Err("This looks like a binary file.".into());
            }
            Ok(Shown::Text(text, cut))
        }
        _ => Err("No preview for this kind of file.".into()),
    }
}

/// Draw a PDF's first pages as BGRA images, white behind them.
#[cfg(target_os = "macos")]
fn pdf_pages(bytes: &[u8]) -> Result<(Vec<Arc<RenderImage>>, usize), String> {
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGDataProvider,
        CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality, CGPDFBox, CGPDFDocument,
        CGPDFPage,
    };
    use smallvec::smallvec;

    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or("Could not read the PDF.")?;
    let doc =
        CGPDFDocument::with_provider(Some(&provider)).ok_or("This PDF could not be opened.")?;
    let total = CGPDFDocument::number_of_pages(Some(&doc));
    if total == 0 {
        return Err("This PDF has no pages (or is locked).".into());
    }
    let space = CGColorSpace::new_device_rgb().ok_or("No colour space.")?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let mut pages = Vec::new();
    for n in 1..=total.min(PDF_PAGES) {
        let Some(page) = CGPDFDocument::page(Some(&doc), n) else {
            continue;
        };
        let rect = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
        let turned = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90;
        let (w_pt, h_pt) = if turned {
            (rect.size.height, rect.size.width)
        } else {
            (rect.size.width, rect.size.height)
        };
        if w_pt <= 0. || h_pt <= 0. {
            continue;
        }
        let scale = PDF_WIDTH / w_pt;
        let (w, h) = (
            (w_pt * scale).round() as usize,
            (h_pt * scale).round() as usize,
        );
        if w == 0 || h == 0 || w * h > 40_000_000 {
            continue;
        }
        // SAFETY: a null data pointer lets Core Graphics own the buffer.
        let ctx = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, w * 4, Some(&space), info)
        }
        .ok_or("Could not draw the PDF.")?;
        CGContext::set_rgb_fill_color(Some(&ctx), 1., 1., 1., 1.);
        CGContext::fill_rect(
            Some(&ctx),
            CGRect::new(CGPoint::new(0., 0.), CGSize::new(w as f64, h as f64)),
        );
        CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
        CGContext::scale_ctm(Some(&ctx), scale, scale);
        let fit = CGPDFPage::drawing_transform(
            Some(&page),
            CGPDFBox::CropBox,
            CGRect::new(CGPoint::new(0., 0.), CGSize::new(w_pt, h_pt)),
            0,
            true,
        );
        CGContext::concat_ctm(Some(&ctx), fit);
        CGContext::draw_pdf_page(Some(&ctx), Some(&page));
        let ptr = CGBitmapContextGetData(Some(&ctx)) as *const u8;
        if ptr.is_null() {
            continue;
        }
        // SAFETY: the context's buffer is w*h*4 bytes and lives as long as `ctx`.
        let bgra = unsafe { std::slice::from_raw_parts(ptr, w * h * 4) }.to_vec();
        let Some(buffer) = image::RgbaImage::from_raw(w as u32, h as u32, bgra) else {
            continue;
        };
        pages.push(Arc::new(RenderImage::new(smallvec![image::Frame::new(
            buffer
        )])));
    }
    if pages.is_empty() {
        return Err("This PDF could not be drawn.".into());
    }
    Ok((pages, total))
}

#[cfg(not(target_os = "macos"))]
fn pdf_pages(_: &[u8]) -> Result<(Vec<Arc<RenderImage>>, usize), String> {
    Err("PDF preview needs macOS. Use Open to view it.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_come_from_the_extension() {
        assert_eq!(kind_of("logo.PNG"), Kind::Image(ImageFormat::Png));
        assert_eq!(kind_of("a/b/invoice.pdf"), Kind::Pdf);
        assert_eq!(kind_of("data.json"), Kind::Text("json"));
        assert_eq!(kind_of("README"), Kind::Text("text"));
        assert_eq!(kind_of("notes"), Kind::Other);
        assert_eq!(kind_of("backup.tar.gz"), Kind::Archive);
        assert_eq!(kind_of("site.zip"), Kind::Zip);
    }

    #[test]
    fn csv_cells_keep_their_quotes_and_commas() {
        let rows = parse_table("a,b\n\"x, y\",\"say \"\"hi\"\"\"\r\n3,", b',', 10);
        assert_eq!(
            rows,
            [vec!["a", "b"], vec!["x, y", "say \"hi\""], vec!["3", ""]]
        );
        assert_eq!(parse_table("1\n2\n3\n", b',', 2).len(), 2);
        assert_eq!(Rich::of("t.TSV"), Some(Rich::Table(b'\t')));
        assert_eq!(Rich::of("a.txt"), None);
    }

    #[test]
    fn a_json_tree_opens_where_asked() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"a":1,"b":{"c":[true,null]}}"#).unwrap();
        let open = json_first_open(&v);
        let rows = json_rows(&v, &open, 100);
        let lines: Vec<_> = rows
            .iter()
            .map(|r| (r.depth, r.key.as_str(), r.value.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (0, "", "{2}"),
                (1, "a", "1"),
                (1, "b", "{1}"),
                (2, "c", "[2]")
            ]
        );
        assert_eq!(rows[3].path, "/b/c");
        assert_eq!(json_rows(&v, &open, 2).len(), 2);
    }

    #[test]
    fn text_previews_stop_at_a_line() {
        let Ok(Shown::Text(text, cut)) = decode(Kind::Text("text"), b"one\ntwo\nthr".to_vec(), 99)
        else {
            panic!("text should decode");
        };
        assert_eq!(text, "one\ntwo");
        assert!(cut);
    }

    #[test]
    fn big_images_are_not_fetched() {
        assert_eq!(Kind::Pdf.fetch_limit(10), Some(10));
        assert_eq!(Kind::Pdf.fetch_limit(VIEW_MAX + 1), None);
        assert_eq!(Kind::Text("text").fetch_limit(VIEW_MAX), Some(TEXT_MAX));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod pdf_tests {
    #[test]
    fn a_real_pdf_draws_white_pages() {
        let path = "/System/Library/ProductDocuments/ProductGuides/ENERGY STAR.pdf";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let (pages, total) = super::pdf_pages(&bytes).expect("pdf draws");
        assert!(total >= 1 && !pages.is_empty());
        let size = pages[0].size(0);
        assert_eq!(size.width.0 as f64, super::PDF_WIDTH);
        assert!(size.height.0 > 0);
    }
}
