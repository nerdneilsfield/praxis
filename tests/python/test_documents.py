import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'src/python'))
from praxis import documents as docs


@unittest.skipUnless(docs._engine(), 'build Praxis and set PRAXIS_BIN')
class Documents(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_office(self):
        path = self.root / '例.docx'
        blocks = [{'text': '实验', 'style': 'Heading 1'}, {'table': [['x', 'y']]}]
        docs.word_write(path, blocks)
        with self.assertRaises(FileExistsError):
            docs.word_write(path, ['replace'])
        self.assertEqual(docs.word_read(path), blocks)
        path = path.with_suffix('.xlsx')
        docs.excel_write(path, {'数据': [[1, 2, '=A1+B1']], '备注': [['通过']]})
        self.assertEqual(docs.excel_read(path), ['数据', '备注'])
        self.assertEqual(docs.excel_read(path, '数据', cells='B1:C1'), [(2, '=A1+B1')])
        path = path.with_suffix('.pptx')
        docs.slides_write(path, [{'title': '实验', 'bullets': ['数据', '验证'], 'notes': '说明'}])
        slide = docs.slides_read(path, 1)[1]
        self.assertIn('实验', slide['text'])
        self.assertEqual(slide['notes'], '说明')

    def test_pdf(self):
        path = self.root / 'file.pdf'
        docs.pdf_write(path, ['First', '检索 needle', 'Last'])
        self.assertEqual(list(docs.pdf_read(path, [3, 1])), [3, 1])
        self.assertIn('检索', docs.pdf_read(path, 2)[2])
        hits = docs.pdf_search(path, 'NEEDLE')
        self.assertEqual([h['page'] for h in hits], [2])
        self.assertTrue(hits[0]['rects'])
        self.assertFalse(docs.pdf_search(path, 'needle', pages=[1]))
        with self.assertRaises(IndexError):
            docs.pdf_read(path, 0)
        image = path.with_suffix('.png')
        docs.pdf_render(path, 2, image)
        self.assertTrue(image.read_bytes().startswith(b'\x89PNG'))
        md = '# 结论\n\n- **验证**\n\n| 名称 | 值 |\n|---|---|\n| 项目 | 42 |\n\n<script>alert(1)</script>'
        docs.markdown_pdf(path, md, overwrite=True)
        self.assertIn('项目', docs.pdf_read(path)[1])
        html = path.with_suffix('.html')
        docs.markdown_html(html, md)
        self.assertIn('<table>', html.read_text())
        self.assertNotIn('<script>', html.read_text())

    def test_answer(self):
        path = self.root / 'answer.html'
        docs.answer_html(path, '---\ntitle: 方案\n---\n## 对比\n```flow\n开始 -> 完成\n```', template='sheet')
        self.assertIn('方案', path.read_text())
        self.assertIn('<svg', path.read_text())
        self.assertIn('dashboard', docs.html_help())
        docs.answer_html(path, "## 数据\n```bars\n测试 | 33\n```\n<script>alert(1)</script>",
                         template='dashboard', theme='forest', overwrite=True)
        self.assertIn('<meter', path.read_text())
        self.assertNotIn('<script>', path.read_text())
