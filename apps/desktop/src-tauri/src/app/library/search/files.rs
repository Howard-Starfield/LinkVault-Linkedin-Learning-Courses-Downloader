//! Read only provider-selected, verified files. No extraction to disk or external tools.
use crate::app::safe_output_filesystem::{
    open_verified_file, validate_output_root_for_read, ValidatedOutputRoot,
};
use std::{
    io::{Cursor, Read},
    path::{Component, Path},
    sync::LazyLock,
};

const MIB: usize = 1024 * 1024;
const MAX: usize = 16 * MIB;

pub(in crate::app::library) fn supported(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "txt"
            | "md"
            | "markdown"
            | "srt"
            | "vtt"
            | "html"
            | "htm"
            | "csv"
            | "tsv"
            | "pdf"
            | "docx"
            | "pptx"
            | "xlsx"
            | "bin"
    )
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub(super) fn read(
    root: &ValidatedOutputRoot,
    path: &Path,
    recorded: Option<u64>,
) -> Option<String> {
    let relative = path.strip_prefix(root.path()).ok()?;
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        || !supported(path)
    {
        return None;
    }
    let parent = validate_output_root_for_read(path.parent()?).ok()?;
    if !parent.canonical_path().starts_with(root.canonical_path()) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    let len = meta.len();
    if !meta.is_file() || len > 32 * MIB as u64 || recorded.is_some_and(|n| n != len) {
        return None;
    }
    let file = open_verified_file(path, len, root.canonical_path()).ok()?;
    let mut bytes = Vec::new();
    file.take(len + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != len {
        return None;
    }
    decode(&extension(path), bytes)
}

pub(in crate::app::library) fn decode(ext: &str, bytes: Vec<u8>) -> Option<String> {
    // Inline Coursera assets may have a .bin suffix regardless of format.
    if ext == "pdf" || (ext == "bin" && bytes.starts_with(b"%PDF-")) {
        let pdf = lopdf::Document::load_mem_with_options(
            &bytes,
            lopdf::LoadOptions::with_max_decompressed_size(4 * MIB),
        )
        .ok()?;
        if pdf.is_encrypted() {
            return None;
        }
        let pages = pdf.get_pages();
        if pages.len() > 1000 {
            return None;
        }
        let mut text = String::new();
        for group in pages.keys().copied().collect::<Vec<_>>().chunks(8) {
            for chunk in pdf.extract_text_chunks_with_limit(group, 2 * MIB) {
                let Ok(part) = chunk else { continue };
                if text.len() + part.len() > MAX {
                    return None;
                }
                text.push_str(&part);
            }
            text.push(' ');
        }
        return Some(text);
    }
    if matches!(ext, "docx" | "pptx" | "xlsx") || (ext == "bin" && bytes.starts_with(b"PK\x03\x04"))
    {
        return office(&bytes);
    }
    if bytes.len() > MAX || bytes.contains(&0) {
        return None;
    }
    let raw = String::from_utf8(bytes).ok()?;
    match ext {
        "vtt" | "srt" => Some(captions(&raw)),
        "html" | "htm" => markup(&raw),
        _ => Some(raw),
    }
}

fn markup(raw: &str) -> Option<String> {
    if raw.len() > 2 * MIB {
        return None;
    }
    let doc = dom_query::Document::from(raw);
    doc.select("head,script,style,template,noscript,[hidden]")
        .remove();
    Some(doc.formatted_text().to_string())
}

fn office(bytes: &[u8]) -> Option<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    if zip.len() > 4096 {
        return None;
    }
    let mut left = MAX;
    let mut text = String::new();
    for i in 0..zip.len() {
        let mut member = zip.by_index(i).ok()?;
        let member_name = member.name().ok()?;
        let name = member_name.as_ref();
        if !crate::app::security::is_safe_relative_archive_path(Path::new(name)) {
            return None;
        }
        if !(matches!(name, "word/document.xml" | "xl/sharedStrings.xml")
            || name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
        {
            continue;
        }
        if member.size() > 2 * MIB as u64 || member.size() > left as u64 {
            return None;
        }
        let mut xml = String::new();
        let size = member.size() as usize;
        (&mut member)
            .take(size as u64 + 1)
            .read_to_string(&mut xml)
            .ok()?;
        if xml.len() != size {
            return None;
        }
        left -= size;
        text.push_str(&markup(&xml)?);
        text.push(' ');
    }
    (!text.trim().is_empty()).then_some(text)
}

pub(super) fn captions(raw: &str) -> String {
    static TAG: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<[^>\n]*>").expect("static caption tag pattern"));
    let mut cue = false;
    let mut result = String::new();
    for line in raw.lines().map(str::trim) {
        if line.is_empty() {
            cue = false;
        } else if line.contains("-->") {
            cue = true;
        } else if cue {
            result.push_str(&TAG.replace_all(line, ""));
            result.push(' ');
        }
    }
    result
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn document_text_without_extracting_files() {
        use lopdf::{dictionary, Document, Stream};
        use std::io::Write;
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let font =
            doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier"});
        let stream = doc.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf (Print design) Tj ET".to_vec(),
        ));
        let page = doc.add_object(
            dictionary! {"Type"=>"Page","Parent"=>pages,"Contents"=>stream,
            "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>font}}},
        );
        doc.objects.insert(
            pages,
            dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}.into(),
        );
        let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        assert!(decode("pdf", bytes).unwrap().contains("Print design"));
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"<w:document><w:t>Typography</w:t></w:document>")
            .unwrap();
        assert!(decode("docx", zip.finish().unwrap().into_inner())
            .unwrap()
            .contains("Typography"));
    }

    #[test]
    fn only_visible_text_and_verified_local_files() {
        let root = tempfile::tempdir().unwrap();
        let safe = validate_output_root_for_read(root.path()).unwrap();
        let file = root.path().join("lecture.html");
        std::fs::write(
            &file,
            "<h1>Lecture</h1><script>hidden</script><a href='private'>A &amp; B</a>",
        )
        .unwrap();
        let text = read(&safe, &file, None).unwrap();
        assert!(text.contains("Lecture") && text.contains("A & B"));
        assert!(!text.contains("private") && !text.contains("hidden"));
        assert!(read(&safe, &file, Some(2)).is_none());
        assert!(read(&safe, &root.path().join("inner/../lecture.html"), None).is_none());
        assert!(decode("pdf", b"invalid".to_vec()).is_none());
        assert_eq!(
            captions("WEBVTT\n\n00:00.000 --> 00:02.000\n<b>News</b> &amp; notes\n"),
            "News & notes "
        );
    }
}
