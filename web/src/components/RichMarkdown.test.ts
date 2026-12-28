import { expect, test } from "bun:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import ReactMarkdown from "react-markdown";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import { RichMarkdown, hasChatMath, normalizeChatMath, splitMarkdownBlocks } from "./RichMarkdown";

test("closed formulas render in the active streaming block", () => {
  for (const source of [
    "$x$", String.raw`\(x\)`, "$$x$$", "$$\nx\n$$", String.raw`\[x\]`,
    "\\[\nx\n\\]", "```math\nx\n```", "~~~katex\nx\n~~~",
  ]) {
    expect(hasChatMath(source)).toBe(true);
    const blocks = splitMarkdownBlocks(normalizeChatMath("intro\n\n" + source));
    const html = renderToStaticMarkup(
      React.createElement(ReactMarkdown, { remarkPlugins: [remarkMath], rehypePlugins: [rehypeKatex] }, blocks[1]),
    );
    expect(html).toContain(source === "$x$" || source.startsWith("\\(") ? 'class="katex"' : 'class="katex-display"');
  }
});

test("code, paths, escapes and incomplete delimiters stay literal", () => {
  for (const source of [
    "`$x$ \\(x\\)`", "```sh\n$x$\n\n\\[x\\]\n```", "    $x$",
    String.raw`C:\work\(x\)\file`, String.raw`\\(x\\) \$x\$`, "$x", "cost $5 and $10",
    "````md\n```math\nx\n```\n\n$x$\n````",
  ]) {
    expect(hasChatMath(source)).toBe(false);
    expect(splitMarkdownBlocks(source)).toEqual([source]);
    const literal = source === "$x" || source === "cost $5 and $10" ? source.replaceAll("$", "\\$") : source;
    expect(normalizeChatMath(source + "\n\n" + String.raw`\(y\)`)).toBe(literal + "\n\n$y$");
  }
});

test("quoted code is literal and adjacent display delimiters stay independent", () => {
  const quote = "> ~~~sh\n> echo \\(x\\)\n> ~~~";
  expect(normalizeChatMath(quote)).toBe(quote);
  expect(normalizeChatMath("$$x$$ and $$y$$")).toBe("$$x$$ and $$y$$");
  expect(normalizeChatMath("结果：\\[x+y\\]。")).toBe("结果：\n$$\nx+y\n$$\n。");
});

test("currency remains literal next to a formula without changing code", () => {
  const source = "费用 $5 和 $10，公式 $x^2$，代码 `$20`";
  const html = renderToStaticMarkup(
    React.createElement(ReactMarkdown, { remarkPlugins: [remarkMath], rehypePlugins: [rehypeKatex] }, normalizeChatMath(source)),
  );
  expect(html).toContain("费用 $5 和 $10");
  expect(html).toContain("<code>$20</code>");
  expect(html.match(/class="katex"/g)).toHaveLength(1);
});

test("list fences preserve shell variables next to math", () => {
  const source = "- ~~~sh\n  echo $HOME\n  ~~~\n\n$x$";
  expect(normalizeChatMath(source)).toBe(source);
  const unclosed = "- ~~~sh\n  echo $HOME\n$x$";
  expect(hasChatMath(unclosed)).toBe(true);
  expect(normalizeChatMath(unclosed)).toBe(unclosed);
});

function renderReply(content: string, props: Partial<React.ComponentProps<typeof RichMarkdown>> = {}) {
  return renderToStaticMarkup(React.createElement(RichMarkdown, { content, workspace: "/project", ...props }));
}

test("fenced image paths resolve against the current workspace or Markdown directory", () => {
  const html = renderReply([
    "```", "/project/plots/trend 1.PNG", "```", "",
    "```text", "../assets/对比.svg", "", '"./new file.webp"', "file:///project/a%20b.jpg", "```", "",
    "结果 ```chart.gif```",
  ].join("\n"), { filePath: "notes/report.md" });
  expect(html.match(/<img /g)).toHaveLength(5);
  for (const path of ["plots/trend 1.PNG", "assets/对比.svg", "notes/new file.webp", "a b.jpg", "notes/chart.gif"]) {
    const query = new URLSearchParams({ workspace: "/project", path }).toString().replaceAll("&", "&amp;");
    expect(html).toContain(`src="/api/files/raw?${query}"`);
  }
  expect(html).toContain("/project/plots/trend 1.PNG");
});

test("external images require opening the file, code and URLs stay literal", () => {
  const external = renderReply("```\n/tmp/out.png\n../other.jpg\n~/test.svg\n```");
  expect(external.match(/只读预览/g)).toHaveLength(3);
  expect(external).not.toContain("/api/files/raw");
  for (const content of [
    "```sh\necho ./photo.png\n```", "```python\nchart.png\n```", "```\nnotes.txt\nchart.jpg\n```",
    "```\nhttps://example.org/test.jpg\n```", "```\n//example.org/test.png\n```", "```\nfile://other/test.png\n```",
    "`chart.png`", "```\nimage = chart.png\n```",
  ]) {
    expect(renderReply(content)).not.toContain("<img ");
  }
  expect(renderReply("```\nplot.png", { streaming: true })).not.toContain("<img ");
  expect(renderReply("```\nplot.png\n```", { workspace: undefined })).not.toContain("<img ");
});

test("drive paths stay on their own volume, including local file URIs", () => {
  const html = renderReply("```\nc:\\repo\\figures\\plot.png\nfile:///C:/repo/图.jpg\nD:\\other\\plot.png\n```", {
    workspace: "C:\\repo", filePath: "docs/index.md",
  });
  expect(html.match(/<img /g)).toHaveLength(2);
  expect(html).toContain("path=figures%2Fplot.png");
  expect(html).toContain("path=%E5%9B%BE.jpg");
  expect(html).toContain("只读预览");
});
