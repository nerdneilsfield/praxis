//! Document operations run inside the caller's sandbox. Workspace previews only read a resolved path.
mod html;
mod office;
mod pdf;
use serde_json::{Value, json};
use std::{io::Write, path::Path};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| format!("missing {key}").into())
}
fn pages(value: &Value, count: usize) -> Result<Vec<usize>> {
    if value.is_null() {
        return Ok((1..=count).collect());
    }
    let ids = value
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(value));
    ids.iter()
        .map(|id| {
            id.as_u64()
                .map(|n| n as usize)
                .filter(|n| (1..=count).contains(n))
                .ok_or_else(|| format!("page {id} outside 1..{count}").into())
        })
        .collect()
}
fn write(path: &Path, output: Vec<u8>, overwrite: bool) -> Result<Value> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("missing output directory")?)?;
    tmp.write_all(&output)?;
    if overwrite {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    Ok(json!(path))
}
/// JSON input and output for the Python SDK. A single process handles the whole document.
pub fn execute(input: Value) -> Result<Value> {
    let op = text(&input, "op")?;
    if op == "html_help" {
        return Ok(json!(html::help(input["component"].as_str())?));
    }
    let path = Path::new(text(&input, "path")?);
    let output = match op {
        "pdf_read" | "pdf_search" => return pdf::read(path, &input),
        "pdf_render" => {
            let (_, bytes) = pdf::render(
                path,
                input["page"].as_u64().ok_or("page required")? as usize,
                input["dpi"].as_f64().unwrap_or(144.) as f32,
            )?;
            return write(
                Path::new(text(&input, "output")?),
                bytes,
                input["overwrite"] == true,
            );
        }
        "pdf_write" | "markdown_pdf" => pdf::write(&input)?,
        "excel_read" => return office::excel(path, &input, false),
        "excel_write" => office::write_excel(&input["sheets"])?,
        "word_read" => return office::word(path),
        "word_write" => office::write_word(&input["blocks"])?,
        "slides_read" => return office::slides(path, &input["slides"]),
        "slides_write" => office::write_slides(&input["slides"])?,
        "markdown_html" | "answer_html" => html::render(&input)?,
        _ => return Err(format!("unknown document operation {op}").into()),
    };
    write(path, output, input["overwrite"] == true)
}

pub enum Preview {
    Pdf(usize, Vec<u8>),
    Office(Value),
}
pub fn preview(path: &Path, page: usize, sheet: Option<&str>, column: u32) -> Result<Preview> {
    if page == 0 {
        return Err("page numbers start at 1".into());
    }
    let data = match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "pdf" => {
            let (count, png) = pdf::render(path, page, 120.)?;
            return Ok(Preview::Pdf(count, png));
        }
        "docx" => {
            let blocks = office::word(path)?;
            let blocks = blocks.as_array().unwrap();
            let start = (page - 1).checked_mul(60).ok_or("page out of range")?;
            json!({"kind":"word","pages":blocks.len().div_ceil(60).max(1),"blocks":blocks.get(start..).ok_or("page out of range")?.iter().take(60).collect::<Vec<_>>()})
        }
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => office::excel(
            path,
            &json!({"sheet":sheet,"page":page,"column":column}),
            true,
        )?,
        "pptx" => office::slide_preview(path, page)?,
        _ => return Err("unsupported document format".into()),
    };
    Ok(Preview::Office(data))
}
