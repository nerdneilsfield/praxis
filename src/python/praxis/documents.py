"""Local document operations. Synchronous, inside the same sandbox as the caller."""
from contextlib import contextmanager, closing
from html import escape
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

_PACKAGES = {
    'PIL': 'Pillow>=10', 'pypdfium2': 'pypdfium2>=5,<6', 'docx': 'python-docx>=1.2,<2',
    'pptx': 'python-pptx>=1,<2', 'openpyxl': 'openpyxl>=3.1,<4',
    'markdown_it': 'markdown-it-py>=4,<5', 'reportlab': 'reportlab>=4,<6',
}


def dependencies():
    """Return format-specific library availability in the running interpreter."""
    return {**{name: importlib.util.find_spec(name) is not None for name in _PACKAGES},
            'node': shutil.which('node') is not None}


_env = None


def setup():
    """Install missing document libraries with uv in this interpreter's temporary directory."""
    global _env
    available = dependencies()
    missing = [spec for key, spec in _PACKAGES.items() if not available[key]]
    if missing:
        if not shutil.which('uv'):
            raise RuntimeError('Install uv or install in this Python environment: ' + ' '.join(missing))
        env = tempfile.TemporaryDirectory(prefix='praxis-docs-')
        subprocess.run(['uv', 'pip', 'install', '--python', sys.executable, '--target', env.name,
                        '--only-binary', ':all:', *missing], check=True)
        _env = env
        sys.path.insert(0, env.name)
    return dependencies()


@contextmanager
def _output(path, overwrite):
    path = Path(path)
    if path.exists() and not overwrite:
        raise FileExistsError(path)
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        file = Path(tmp) / path.name
        yield file
        if overwrite:
            file.replace(path)
        else:
            os.link(file, path)


def _pages(doc, pages):
    if pages is None:
        return range(1, len(doc) + 1)
    return [pages] if isinstance(pages, int) else pages


def _page(doc, n):
    if not 1 <= n <= len(doc):
        raise IndexError(f'page {n} outside 1..{len(doc)}')
    return doc[n - 1]


def pdf_read(path, pages=None):
    """PDF text by one-based page number. Pass 2, [1, 3] or range(4, 8)."""
    import pypdfium2 as pdf
    result = {}
    with pdf.PdfDocument(path) as doc:
        for n in _pages(doc, pages):
            with closing(_page(doc, n)) as page, closing(page.get_textpage()) as text:
                result[n] = text.get_text_bounded().replace('\r\n', '\n')
    return result


def pdf_search(path, query, *, pages=None, limit=30, case_sensitive=False):
    """Find literal text in PDFium. Return page, excerpt and PDF rectangles per hit."""
    import pypdfium2 as pdf
    if not query or limit < 1:
        raise ValueError('nonempty query and positive limit required')
    hits = []
    with pdf.PdfDocument(path) as doc:
        for n in _pages(doc, pages):
            with closing(_page(doc, n)) as page, closing(page.get_textpage()) as text:
                search = text.search(query, match_case=case_sensitive)
                while match := search.get_next():
                    pos, length = match
                    start = max(0, pos - 65)
                    count = min(text.count_chars(), pos + length + 65) - start
                    rects = [text.get_rect(i) for i in range(text.count_rects(pos, length))]
                    hits.append(dict(page=n, excerpt=text.get_text_range(start, count), rects=rects))
                    if len(hits) == limit:
                        return hits
    return hits


def pdf_render(path, page, output, *, dpi=144, overwrite=False):
    """Render one PDF page to PNG for visual inspection of charts and scanned pages."""
    import pypdfium2 as pdf
    with pdf.PdfDocument(path) as doc, closing(_page(doc, page)) as source, _output(output, overwrite) as out:
        source.render(scale=dpi / 72).to_pil().save(out, format='PNG')
    return str(output)


def word_read(path):
    """DOCX paragraphs and tables in document order, preserving heading styles."""
    from docx import Document
    from docx.table import Table
    return [dict(table=[[c.text for c in r.cells] for r in item.rows]) if isinstance(item, Table)
            else dict(text=item.text, style=item.style.name) for item in Document(path).iter_inner_content()]


def word_write(path, blocks, *, overwrite=False):
    """Create DOCX from strings or {text,style} and {table:[[...]]} blocks."""
    from docx import Document
    doc = Document()
    for b in blocks:
        if isinstance(b, str):
            doc.add_paragraph(b)
        elif 'table' in b:
            rows = b['table']
            table = doc.add_table(rows=0, cols=max(map(len, rows)), style='Table Grid')
            for row in rows:
                cells = table.add_row().cells
                for cell, value in zip(cells, row):
                    cell.text = str(value)
        else:
            doc.add_paragraph(b['text'], style=b.get('style'))
    with _output(path, overwrite) as out:
        doc.save(out)
    return str(path)


def excel_read(path, sheet=None, *, cells=None, data_only=False):
    """XLSX sheet names or one sheet's rows. cells='B2:D12' limits the range. Formulas are preserved by default."""
    from openpyxl import load_workbook
    from openpyxl.utils.cell import range_boundaries
    book = load_workbook(path, read_only=True, data_only=data_only)
    try:
        if sheet is None:
            return book.sheetnames
        bounds = {}
        if cells:
            bounds = dict(zip(('min_col','min_row','max_col','max_row'), range_boundaries(cells)))
        return list(book[sheet].iter_rows(values_only=True, **bounds))
    finally:
        book.close()


def excel_write(path, sheets, *, overwrite=False):
    """Stream XLSX rows from {sheet_name: rows}. Strings starting with '=' are formulas."""
    from openpyxl import Workbook
    if not sheets:
        raise ValueError('provide at least one sheet')
    with _output(path, overwrite) as out:
        book = Workbook(write_only=True)
        for title, rows in sheets.items():
            sheet = book.create_sheet(title)
            for row in rows:
                sheet.append(row)
        book.save(out)
    return str(path)


def slides_read(path, slides=None):
    """PPTX text, tables and notes by one-based slide number."""
    from pptx import Presentation
    deck = Presentation(path).slides
    result = {}
    for n in _pages(deck, slides):
        slide = _page(deck, n)
        result[n] = dict(text=[s.text for s in slide.shapes if s.has_text_frame],
                         tables=[[[c.text for c in r.cells] for r in s.table.rows] for s in slide.shapes if s.has_table],
                         notes=slide.notes_slide.notes_text_frame.text if slide.has_notes_slide else '')
    return result


def slides_write(path, slides, *, overwrite=False):
    """Create editable 16:9 PPTX from [{title, bullets:[...], notes}]."""
    from pptx import Presentation
    from pptx.util import Inches
    deck = Presentation()
    deck.slide_width = Inches(13 + 1 / 3)
    for entry in slides:
        slide = deck.slides.add_slide(deck.slide_layouts[1])
        slide.shapes.title.text = entry['title']
        body = slide.placeholders[1]
        body.width = slide.shapes.title.width = deck.slide_width - Inches(1)
        body.text = '\n'.join(entry.get('bullets', []))
        if 'notes' in entry:
            slide.notes_slide.notes_text_frame.text = entry['notes']
    with _output(path, overwrite) as out:
        deck.save(out)
    return str(path)


def _markdown():
    from markdown_it import MarkdownIt
    return MarkdownIt('commonmark', {'html': False}).enable(['table', 'strikethrough'])


def markdown_html(path, markdown, *, title='Praxis', overwrite=False):
    """Render Markdown with tables and escaped raw HTML to a responsive HTML file."""
    body = _markdown().render(markdown)
    css = '''body{max-width:50rem;margin:auto;padding:3vw;font:17px/1.7 system-ui;color:#172a39;overflow-wrap:anywhere}
    pre,table{display:block;overflow:auto}pre,blockquote,th{background:#edf4fa;padding:1em}td,th{border:1px solid #adc0c9;padding:.5em}
    table{border-collapse:collapse}img{max-width:100%}h1,h2{color:#194f69}a{color:#00689d}'''
    with _output(path, overwrite) as out:
        out.write_text('<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">'
                       f'<title>{escape(title)}</title><style>{css}</style><main>{body}</main>', encoding='utf8')
    return str(path)


def _pdf(path, chunks, overwrite, font):
    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfbase.cidfonts import UnicodeCIDFont
    from reportlab.pdfbase.ttfonts import TTFont
    from reportlab.lib.styles import ParagraphStyle
    from reportlab.lib.pagesizes import A4
    from reportlab.platypus import SimpleDocTemplate, Paragraph, PageBreak, Table
    face = TTFont('PraxisText', str(font)) if font else UnicodeCIDFont('STSong-Light')
    pdfmetrics.registerFont(face)
    style = ParagraphStyle('body',fontName=face.fontName,fontSize=11,leading=17,wordWrap='CJK',spaceAfter=8)
    story = []
    with _output(path, overwrite) as out:
        doc = SimpleDocTemplate(str(out), pagesize=A4, leftMargin=48, rightMargin=48, topMargin=52, bottomMargin=52)
        for kind, data in chunks:
            if kind == 'break':
                story.append(PageBreak())
            elif kind == 'table':
                cells = [[Paragraph(escape(c), style) for c in row] for row in data]
                story.append(Table(cells, colWidths=(doc.width-12)/len(data[0]), repeatRows=1,
                    style=[('BACKGROUND',(0,0),(-1,0),'#dcebf5'),('GRID',(0,0),(-1,-1),.5,'#acc0cf')]))
            else:
                size = {'h1':22,'h2':17,'h3':14,'code':9}.get(kind,11)
                fmt = ParagraphStyle(kind,parent=style,fontSize=size,leading=size*1.55,keepWithNext=kind.startswith('h'))
                text = escape(data).replace('\n','<br/>')
                if kind=='code':
                    text=text.replace(' ','&#160;')
                story.append(Paragraph(text or '&#160;',fmt))
        if not story:
            raise ValueError('empty PDF content')
        doc.build(story)
    return str(path)


def pdf_write(path, pages, *, font=None, overwrite=False):
    """Generate a PDF from text or a list of pages. Long text flows onto additional pages."""
    def chunks():
        for i, text in enumerate([pages] if isinstance(pages, str) else pages):
            if i:
                yield 'break', None
            yield 'text', text
    return _pdf(path, chunks(), overwrite, font)


def markdown_pdf(path, markdown, *, font=None, overwrite=False):
    """Typeset Markdown headings, paragraphs, list items, tables and code in a PDF. Optional TTF path."""
    def chunks():
        table = None
        heading = 'text'
        prefix = ''
        for token in _markdown().parse(markdown):
            if token.type == 'table_open':
                table = []
            elif token.type == 'tr_open':
                table.append([])
            elif token.type == 'table_close':
                yield 'table', table
                table = None
            elif token.type == 'list_item_open':
                prefix = '• '
            elif token.type == 'heading_open':
                heading = token.tag
            elif token.type in ('code_block','fence'):
                yield 'code', token.content.rstrip()
            elif token.type == 'inline':
                text = ''.join('\n' if x.type in ('hardbreak','softbreak') else x.content for x in token.children)
                if table is not None:
                    table[-1].append(text)
                else:
                    yield heading, prefix + text
                    prefix = ''
            elif token.type == 'paragraph_open':
                heading = 'text'
    return _pdf(path, chunks(), overwrite, font)


def _am(*args, draft=None):
    cli = Path(__file__).with_name('am.mjs')
    if not cli.exists():
        cli = Path(__file__).resolve().parents[3] / 'third_party/answer-me-with-html/am.mjs'
    with tempfile.TemporaryDirectory() as home:
        result = subprocess.run(['node',str(cli),*args],input=draft,text=True,capture_output=True,
            env={**os.environ, 'AM_HOME':home, 'AM_NO_UPDATE_CHECK':'1'})
        if result.returncode:
            raise ValueError(result.stderr or result.stdout)
        return result.stdout


def html_help(component=None):
    """List Answer Me With HTML components or show the syntax of a specific component."""
    return _am('help',component) if component else _am('list')


def answer_html(path, draft, *, template='doc', theme='auto', overwrite=False):
    """Render an authored Answer Me With HTML draft offline. Use doc/sheet and paper/blueprint/shadcn/auto."""
    with _output(path, overwrite) as out:
        _am('render','-','--no-open','--template',template,'--theme',theme,'-o',str(out.absolute()),draft=draft)
    return str(path)


def _capabilities():
    available = dependencies()
    for name, requirements in {
        'dependencies': (), 'setup': (), 'pdf_read': ('pypdfium2',),
        'pdf_search': ('pypdfium2',), 'pdf_render': ('pypdfium2', 'PIL'),
        'pdf_write': ('reportlab',), 'word_read': ('docx',), 'word_write': ('docx',),
        'excel_read': ('openpyxl',), 'excel_write': ('openpyxl',),
        'slides_read': ('pptx',), 'slides_write': ('pptx',),
        'markdown_html': ('markdown_it',), 'markdown_pdf': ('markdown_it', 'reportlab'),
        'html_help': ('node',), 'answer_html': ('node',),
    }.items():
        missing = [key for key in requirements if not available[key]]
        reason = None
        if missing:
            reason = 'Node.js required' if 'node' in missing else f"Missing {', '.join(missing)}. Use praxis.documents.setup()"
        yield dict(name='documents.' + name, available=not missing, reason=reason,
                   help=f"praxis.documents.{name} — {globals()[name].__doc__}")
