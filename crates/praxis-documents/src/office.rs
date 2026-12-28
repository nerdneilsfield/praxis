use super::{Result, pages, text};
use calamine::{Data, Reader, open_workbook_auto};
use docx_rs::{Docx, Paragraph, Run, Style, StyleType, Table, TableCell, TableRow};
use ppt_rs::{Presentation, generator::SlideContent};
use roxmltree::{Document, Node};
use rust_xlsxwriter::{Formula, Workbook, utility::column_name_to_number};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};
use zip::ZipArchive;

type Package = ZipArchive<File>;
fn xml(zip: &mut Package, path: &str) -> Result<String> {
    let file = zip.by_name(path)?;
    const MAX: u64 = 64 << 20;
    if file.size() > MAX {
        return Err(format!("{path} exceeds 64 MiB").into());
    }
    let mut body = String::new();
    file.take(MAX + 1).read_to_string(&mut body)?;
    Ok(body)
}
fn is(n: Node, name: &str) -> bool {
    n.is_element() && n.tag_name().name() == name
}
fn attr<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}
fn paragraph(p: Node) -> String {
    p.descendants()
        .filter(|n| n.is_element())
        .filter_map(|n| match n.tag_name().name() {
            "t" => n.text(),
            "tab" => Some("\t"),
            "br" | "cr" => Some("\n"),
            _ => None,
        })
        .collect()
}
fn paragraphs(n: Node) -> String {
    n.descendants()
        .filter(|n| is(*n, "p"))
        .map(paragraph)
        .collect::<Vec<_>>()
        .join("\n")
}
fn table(n: Node) -> Vec<Vec<String>> {
    n.children()
        .filter(|r| is(*r, "tr"))
        .map(|r| {
            r.children()
                .filter(|c| is(*c, "tc"))
                .map(paragraphs)
                .collect()
        })
        .collect()
}
pub fn word(path: &Path) -> Result<Value> {
    let mut zip = Package::new(File::open(path)?)?;
    let source = xml(&mut zip, "word/document.xml")?;
    let doc = Document::parse(&source)?;
    let mut styles = std::collections::HashMap::new();
    if zip.index_for_name("word/styles.xml").is_some() {
        let body = xml(&mut zip, "word/styles.xml")?;
        let defs = Document::parse(&body)?;
        for s in defs.descendants().filter(|n| is(*n, "style")) {
            if let (Some(id), Some(name)) = (
                attr(s, "styleId"),
                s.children()
                    .find(|n| is(*n, "name"))
                    .and_then(|v| attr(v, "val")),
            ) {
                styles.insert(id.to_string(), name.to_string());
            }
        }
    }
    let body = doc
        .descendants()
        .find(|n| is(*n, "body"))
        .ok_or("missing Word body")?;
    let mut blocks = Vec::new();
    for n in body.children().filter(|n| n.is_element()) {
        if is(n, "p") {
            let id = n
                .descendants()
                .find(|v| is(*v, "pStyle"))
                .and_then(|v| attr(v, "val"))
                .unwrap_or("Normal");
            let style = styles.get(id).map(String::as_str).unwrap_or(id);
            blocks.push(json!({"text":paragraph(n),"style":style}));
        } else if is(n, "tbl") {
            blocks.push(json!({"table":table(n)}));
        }
    }
    Ok(Value::Array(blocks))
}
fn para(s: &str) -> Paragraph {
    Paragraph::new().add_run(Run::new().add_text(s))
}
pub fn write_word(blocks: &Value) -> Result<Vec<u8>> {
    let mut doc = Docx::new();
    let mut styles = std::collections::HashSet::new();
    for item in blocks.as_array().ok_or("expected blocks")? {
        if let Some(rows) = item["table"].as_array() {
            let mut grid = vec![];
            for row in rows {
                let cells = row
                    .as_array()
                    .ok_or("expected table row")?
                    .iter()
                    .map(|v| TableCell::new().add_paragraph(para(&display(v))))
                    .collect();
                grid.push(TableRow::new(cells));
            }
            doc = doc.add_table(Table::new(grid));
        } else {
            let mut p = para(
                item.as_str()
                    .or_else(|| item["text"].as_str())
                    .ok_or("expected text")?,
            );
            if let Some(style) = item["style"].as_str() {
                let id = style.replace(' ', "");
                if styles.insert(style) {
                    let mut def = Style::new(&id, StyleType::Paragraph).name(style);
                    if style.starts_with("Heading") {
                        def = def.bold().size(if style == "Heading 1" { 36 } else { 28 });
                    }
                    doc = doc.add_style(def);
                }
                p = p.style(&id);
            }
            doc = doc.add_paragraph(p);
        }
    }
    let mut output = Cursor::new(Vec::new());
    doc.build().pack(&mut output)?;
    Ok(output.into_inner())
}
fn display(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}
pub fn write_slides(values: &Value) -> Result<Vec<u8>> {
    let mut deck = Presentation::with_title("Praxis");
    for v in values.as_array().ok_or("expected slides")? {
        let mut s = SlideContent::new(text(v, "title")?);
        if let Some(items) = v["bullets"].as_array() {
            for item in items {
                s = s.add_bullet(&display(item));
            }
        }
        if let Some(notes) = v["notes"].as_str() {
            s = s.notes(notes);
        }
        deck = deck.add_slide(s);
    }
    Ok(deck.build()?)
}
fn relationships(zip: &mut Package, part: &str) -> Result<Vec<(String, String, String)>> {
    let (dir, file) = part.rsplit_once('/').ok_or("bad part path")?;
    let name = format!("{dir}/_rels/{file}.rels");
    if zip.index_for_name(&name).is_none() {
        return Ok(vec![]);
    }
    let source = xml(zip, &name)?;
    let doc = Document::parse(&source)?;
    let mut rels = vec![];
    for n in doc.descendants().filter(|n| is(*n, "Relationship")) {
        let Some(target) = n.attribute("Target") else {
            continue;
        };
        let mut path: Vec<_> = if target.starts_with('/') {
            vec![]
        } else {
            dir.split('/').collect()
        };
        for seg in target.split('/') {
            match seg {
                ".." => {
                    path.pop();
                }
                "." | "" => (),
                _ => path.push(seg),
            }
        }
        rels.push((
            n.attribute("Id").unwrap_or_default().into(),
            n.attribute("Type").unwrap_or_default().into(),
            path.join("/"),
        ));
    }
    Ok(rels)
}
fn slide_order(zip: &mut Package) -> Result<Vec<String>> {
    let rels = relationships(zip, "ppt/presentation.xml")?;
    let source = xml(zip, "ppt/presentation.xml")?;
    let doc = Document::parse(&source)?;
    doc.descendants()
        .filter(|n| is(*n, "sldId"))
        .map(|n| {
            let id = n
                .attributes()
                .find(|a| a.name() == "id" && a.namespace().is_some())
                .ok_or("missing slide ID")?
                .value();
            Ok(rels
                .iter()
                .find(|r| r.0 == id && r.1.ends_with("/slide"))
                .ok_or("missing slide relationship")?
                .2
                .clone())
        })
        .collect()
}
fn slide(zip: &mut Package, part: &str) -> Result<Value> {
    let src = xml(zip, part)?;
    let doc = Document::parse(&src)?;
    let text: Vec<_> = doc
        .descendants()
        .filter(|n| is(*n, "sp"))
        .map(paragraphs)
        .filter(|s| !s.is_empty())
        .collect();
    let tables: Vec<_> = doc
        .descendants()
        .filter(|n| is(*n, "tbl"))
        .map(table)
        .collect();
    let mut notes = String::new();
    if let Some((_, _, path)) = relationships(zip, part)?
        .iter()
        .find(|r| r.1.ends_with("/notesSlide"))
        && zip.index_for_name(path).is_some()
    {
        let src = xml(zip, path)?;
        let doc = Document::parse(&src)?;
        notes = doc
            .descendants()
            .filter(|n| {
                is(*n, "sp")
                    && !n
                        .descendants()
                        .any(|p| is(p, "ph") && p.attribute("type").is_some_and(|t| t != "body"))
            })
            .map(paragraphs)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    }
    Ok(json!({"text":text,"tables":tables,"notes":notes}))
}
pub fn slides(path: &Path, selection: &Value) -> Result<Value> {
    let mut zip = Package::new(File::open(path)?)?;
    let order = slide_order(&mut zip)?;
    let mut rows = vec![];
    for i in pages(selection, order.len())? {
        rows.push(json!([i, slide(&mut zip, &order[i - 1])?]));
    }
    Ok(Value::Array(rows))
}
pub fn slide_preview(path: &Path, page: usize) -> Result<Value> {
    let mut zip = Package::new(File::open(path)?)?;
    let order = slide_order(&mut zip)?;
    if order.is_empty() {
        return Ok(json!({"kind":"empty","pages":1,"message":"演示文稿没有幻灯片"}));
    }
    Ok(
        json!({"kind":"slides","pages":order.len(),"slide":slide(&mut zip,order.get(page-1).ok_or("invalid slide")?)?}),
    )
}
pub fn write_excel(sheets: &Value) -> Result<Vec<u8>> {
    let mut book = Workbook::new();
    let sheets = sheets.as_array().ok_or("expected sheets")?;
    if sheets.is_empty() {
        return Err("provide at least one sheet".into());
    }
    for sheet in sheets {
        let ws = book.add_worksheet();
        ws.set_name(text(sheet, "name")?)?;
        for (r, row) in sheet["rows"]
            .as_array()
            .ok_or("expected rows")?
            .iter()
            .enumerate()
        {
            for (c, value) in row.as_array().ok_or("expected cells")?.iter().enumerate() {
                let (r, c) = (u32::try_from(r)?, u16::try_from(c)?);
                match value {
                    Value::Null => continue,
                    Value::Bool(b) => ws.write_boolean(r, c, *b)?,
                    Value::Number(n) => ws.write_number(r, c, n.as_f64().ok_or("bad number")?)?,
                    Value::String(s) if s.starts_with('=') => {
                        ws.write_formula(r, c, Formula::new(s))?
                    }
                    Value::String(s) => ws.write_string(r, c, s)?,
                    _ => return Err("invalid cell".into()),
                };
            }
        }
    }
    Ok(book.save_to_buffer()?)
}
fn cell(s: &str) -> Result<(u32, u32)> {
    let s = s.replace('$', "").to_ascii_uppercase();
    let (col, row) = s.split_at(
        s.find(|c: char| c.is_ascii_digit())
            .ok_or("expected A1 address")?,
    );
    if col.is_empty() || col.len() > 3 || !col.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err("invalid column".into());
    }
    let row = row.parse::<u32>()?;
    let col = column_name_to_number(col) as u32;
    if !(1..=1048576).contains(&row) || col >= 16384 {
        return Err("invalid cell".into());
    }
    Ok((row - 1, col))
}
pub fn excel(path: &Path, input: &Value, preview: bool) -> Result<Value> {
    let mut book = open_workbook_auto(path)?;
    let names = book.sheet_names();
    if !preview && input["sheet"].is_null() {
        return Ok(json!(names));
    }
    let name = input["sheet"]
        .as_str()
        .or_else(|| names.first().map(String::as_str))
        .ok_or("empty workbook")?;
    let data = book.worksheet_range(name)?;
    let formulas = if input["data_only"] == true {
        None
    } else {
        Some(book.worksheet_formula(name)?)
    };
    if data.is_empty() && formulas.as_ref().is_none_or(|r| r.is_empty()) {
        if preview {
            return Ok(
                json!({"kind":"excel","sheet":name,"sheets":names,"rows":[],"pages":1,"row":0,"column":0,"columns":0,"total":0}),
            );
        }
        if input["cells"].is_null() {
            return Ok(json!([]));
        }
    }
    let (mut last_row, mut last_col) = data.end().unwrap_or_default();
    if let Some((r, c)) = formulas.as_ref().and_then(|f| f.end()) {
        last_row = last_row.max(r);
        last_col = last_col.max(c);
    }
    let ((r1, c1), (r2, c2)) = if preview {
        let start = u32::try_from(input["page"].as_u64().ok_or("page required")? - 1)?
            .checked_mul(100)
            .ok_or("page overflow")?;
        let left = input["column"].as_u64().unwrap_or(0) as u32;
        (
            (start, left),
            (
                last_row.min(start.saturating_add(99)),
                last_col.min(left.saturating_add(39)),
            ),
        )
    } else if let Some(s) = input["cells"].as_str() {
        let (a, b) = s.split_once(':').unwrap_or((s, s));
        (cell(a)?, cell(b)?)
    } else {
        ((0, 0), (last_row, last_col))
    };
    if r1 > r2 || c1 > c2 || (u64::from(r2 - r1) + 1) * (u64::from(c2 - c1) + 1) > 2_000_000 {
        return Err("invalid or large range, specify cells='A1:D100'".into());
    }
    let value = |pos| {
        if let Some(f) = formulas
            .as_ref()
            .and_then(|v| v.get_value(pos))
            .filter(|s| !s.is_empty())
        {
            return json!(format!("={f}"));
        }
        match data.get_value(pos) {
            None | Some(Data::Empty) => Value::Null,
            Some(Data::Int(n)) => json!(n),
            Some(Data::Float(n)) => json!(n),
            Some(Data::Bool(b)) => json!(b),
            Some(x) => json!(x.to_string()),
        }
    };
    let rows: Vec<Vec<_>> = (r1..=r2)
        .map(|r| (c1..=c2).map(|c| value((r, c))).collect())
        .collect();
    if !preview {
        return Ok(json!(rows));
    }
    Ok(
        json!({"kind":"excel","sheet":name,"sheets":names,"rows":rows,"pages":last_row/100+1,"row":r1,"column":c1,"columns":last_col+1,"total":last_row+1}),
    )
}
