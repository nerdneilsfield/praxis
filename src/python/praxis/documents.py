"""Synchronous bindings to the Praxis Rust document engine. Only Python stdlib is used."""
import json
import os
import shutil
import subprocess


def _engine():
    return os.environ.get('PRAXIS_DOCUMENT_ENGINE') or os.environ.get('PRAXIS_BIN') or shutil.which('praxis')


def _run(op, **params):
    engine = _engine()
    if not engine:
        raise RuntimeError('Full Praxis CLI required. Set PRAXIS_BIN to its path.')
    payload = json.dumps(dict(op=op, **params), default=os.fspath, allow_nan=False).encode('utf-8')
    result = subprocess.run([engine, 'document'], input=payload, capture_output=True)
    if result.returncode:
        message = result.stderr.decode('utf-8', errors='replace').strip()
        if 'outside 1..' in message or 'page outside document' in message:
            raise IndexError(message)
        raise ValueError(message or f'Praxis document engine exited {result.returncode}')
    return json.loads(result.stdout)


def _write(op, path, overwrite, **params):
    if not overwrite and os.path.lexists(path):
        raise FileExistsError(path)
    return _run(op, path=path, overwrite=overwrite, **params)


def _pages(ids):
    return ids if ids is None or isinstance(ids, int) else list(ids)


def pdf_read(path, pages=None):
    """Read PDF text by one-based page number. Use 2, [1, 3] or range(4, 8)."""
    return dict(_run('pdf_read', path=path, pages=_pages(pages)))


def pdf_search(path, query, *, pages=None, limit=30, case_sensitive=False):
    """Find literal text and return page, excerpt and approximate rectangles in PDF points."""
    return _run('pdf_search', path=path, query=query, pages=_pages(pages), limit=limit,
                case_sensitive=case_sensitive)


def pdf_render(path, page, output, *, dpi=144, overwrite=False):
    """Render a PDF page to PNG, including scanned pages."""
    if not overwrite and os.path.lexists(output):
        raise FileExistsError(output)
    return _run('pdf_render', path=path, page=page, output=output, dpi=dpi, overwrite=overwrite)


def pdf_write(path, pages, *, font=None, overwrite=False):
    """Write PDF from text or a list of pages. Optional font path to TTF or OTF."""
    pages = [pages] if isinstance(pages, str) else list(pages)
    return _write('pdf_write', path, overwrite, pages=pages, font=font)


def word_read(path):
    """Read DOCX paragraph styles, text and table rows in document order."""
    return _run('word_read', path=path)


def word_write(path, blocks, *, overwrite=False):
    """Create DOCX from strings or {text,style} and {table:[[...]]} blocks."""
    return _write('word_write', path, overwrite, blocks=list(blocks))


def excel_read(path, sheet=None, *, cells=None, data_only=False):
    """Read sheet names or rows. Use cells='B2:D12' for a range, data_only=True for cached results."""
    result = _run('excel_read', path=path, sheet=sheet, cells=cells, data_only=data_only)
    return result if sheet is None else list(map(tuple, result))


def excel_write(path, sheets, *, overwrite=False):
    """Create XLSX from {sheet_name: rows}. Strings starting with '=' are formulas."""
    values = [dict(name=name, rows=[list(row) for row in rows]) for name, rows in sheets.items()]
    return _write('excel_write', path, overwrite, sheets=values)


def slides_read(path, slides=None):
    """Read PPTX text, tables and speaker notes by one-based slide number."""
    return dict(_run('slides_read', path=path, slides=_pages(slides)))


def slides_write(path, slides, *, overwrite=False):
    """Create editable PPTX from [{title, bullets:[...], notes}]."""
    return _write('slides_write', path, overwrite, slides=list(slides))


def markdown_html(path, markdown, *, title='Praxis', overwrite=False):
    """Render Markdown with tables and escaped raw HTML to an offline page."""
    return _write('markdown_html', path, overwrite, markdown=markdown, title=title)


def markdown_pdf(path, markdown, *, font=None, overwrite=False):
    """Typeset Markdown text, headings, tables, lists and code in PDF with an optional font path."""
    return _write('markdown_pdf', path, overwrite, markdown=markdown, font=font)


def html_help(component=None):
    """Show HTML layouts, themes and component syntax, or one component by name."""
    return _run('html_help', component=component)


def answer_html(path, draft, *, template='doc', theme='auto', overwrite=False):
    """Render a single offline HTML page from extended Markdown. See html_help() for options."""
    return _write('answer_html', path, overwrite, draft=draft, template=template, theme=theme)


def _capabilities():
    available = bool(_engine())
    for name, handler in globals().items():
        if not name.startswith('_') and callable(handler):
            yield dict(name='documents.' + name, available=available,
                       reason=None if available else 'Full Praxis CLI required',
                       help=f'praxis.documents.{name} — {handler.__doc__}')
