import { expect, spyOn, test } from "bun:test";
import { DETAIL_PRESETS } from "../../stores/app";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { rpc } from "../../rpc/connection";
import { buildTimelineItems, readTimelineArtifact, TimelineMedia } from "./Timeline";

function event(seq: number, kind: string, payload: unknown) {
  return { seq, cursor: seq, turn_id: "turn", kind, payload };
}

const finished = event(8, "turn_finished", { acp: true, text: "AB" });
const tool = { execution_id: "shell" };
const start = event(2, "execution_started", tool);
const end = event(7, "execution_finished", { ...tool, output: "final" });

test("ACP timeline page without model_output retains the answer", () => {
  expect(buildTimelineItems([start, end, finished], DETAIL_PRESETS.compact)).toMatchObject([
    { kind: "exec" }, { kind: "assistant", text: "AB" },
  ]);
});

test("ACP progress replaces snapshots and replay keeps the plan between segments", () => {
  const segment = (seq: number, text: string) =>
    event(seq, "model_output", [{ type: "message", content: [{ text }] }]);
  const events = [segment(1, "A"), start,
    event(3, "execution_progress", { ...tool, output: "first" }),
    event(4, "execution_progress", { ...tool, output: "latest" }),
    event(5, "todo_updated", { items: [{ text: "check", status: "pending" }] }),
    segment(6, "B"),
  ];
  expect(buildTimelineItems(events, DETAIL_PRESETS.compact)[1]).toMatchObject({ running: true, output: "latest" });
  expect(buildTimelineItems([...events, end, finished], DETAIL_PRESETS.compact)).toMatchObject([
    { kind: "assistant", text: "A" }, { kind: "exec", running: false, output: "final" },
    { kind: "notice", text: expect.stringContaining("check") }, { kind: "assistant", text: "B", sourceSeqs: [8] },
  ]);
});

function replayMedia(payload: unknown) {
  const [item] = buildTimelineItems([event(1, "model_output", payload)], DETAIL_PRESETS.compact);
  if (item?.kind !== "assistant") throw new Error("missing assistant row");
  const html = item.media?.map((media) => renderToStaticMarkup(
    createElement(TimelineMedia, { sessionId: "viewer", media, onOpenLightbox: () => {} }),
  )).join("");
  return { text: item.text, html };
}

test("inline image and audio replay from serialized history without session-local URLs", () => {
  const image = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
  const audio = "data:audio/wav;base64,UklGRiYAAABXQVZFZm10IBAAAAABAAEAQB8AAEAfAAABAAgAZGF0YQIAAACAgA==";
  const output = [{ type: "message", content: [
    { type: "output_text", text: "示意图", image_url: image },
    { type: "output_text", text: "录音", audio_url: audio },
  ] }];
  const live = replayMedia(output);
  expect(replayMedia(JSON.parse(JSON.stringify({ output })))).toEqual(live);
  expect(live.text).toBe("示意图\n录音");
  expect(live.html).toContain(`src="${image}"`);
  expect(live.html).toContain(`src="${audio}"`);
  expect(live.html).toContain('preload="none"');
  expect(live.html?.toLowerCase()).not.toContain("autoplay");
  const pcm = "data:audio/L16;rate=24000;base64,AQI=";
  expect(replayMedia([{ type: "message", content: [{ type: "output_text", audio_url: pcm }] }]).html)
    .toContain(`src="${pcm}"`);
});

test("media-only replies remain visible without loading remote, active or mismatched sources", () => {
  const { html } = replayMedia([{ type: "message", content: [
    { type: "output_text", image_url: "https://example.invalid/tracker" },
    { type: "output_text", image_url: "data:image/svg+xml;base64,AAAA" },
    { type: "output_text", audio_url: "//example.invalid/music" },
    { type: "output_text", audio_url: "data:image/png;base64,AAAA" },
  ] }]);
  expect(html).not.toContain("src=");
  expect(html).not.toContain("example.invalid");
  expect(html).toContain("图片未加载");
  expect(html).toContain("音频未加载");
});

test("archive replay uses the viewing session, follows byte offsets and rejects mismatched media", async () => {
  const artifact = { id: "art-1", mime: "audio/wav" };
  const output = [{ type: "message", content: [{ type: "output_text", text: "录音",
    artifact_id: artifact.id, mime_type: artifact.mime, audio_url: "https://example.invalid/file" }] }];
  expect(buildTimelineItems([event(1, "model_output", output)], DETAIL_PRESETS.compact)).toMatchObject([
    { kind: "assistant", text: "录音", media: [{ kind: "audio", artifact }] },
  ]);
  const part = { ...artifact, session_id: "viewer", size: 65536, capped: false };
  const first = "QUJD".repeat(21845);
  const call = spyOn(rpc, "call")
    .mockResolvedValueOnce({ ...part, data: first, nextOffset: 65535, eof: false })
    .mockResolvedValueOnce({ ...part, data: "RA==", nextOffset: 65536, eof: true })
    .mockResolvedValueOnce({ ...part, mime: "image/png", data: "RA==", nextOffset: 1, eof: true })
    .mockRejectedValueOnce(new Error("missing"));
  try {
    expect(await readTimelineArtifact("viewer", artifact)).toBe(`data:audio/wav;base64,${first}RA==`);
    expect(call.mock.calls[1]).toEqual(["artifacts/read", {
      session_id: "viewer", ref: "art-1", offset: 65535, limit: 65535,
    }]);
    await expect(readTimelineArtifact("viewer", artifact)).rejects.toThrow("不匹配");
    await expect(readTimelineArtifact("viewer", artifact)).rejects.toThrow("missing");
  } finally {
    call.mockRestore();
  }
});

test("binary archives offer explicit downloads without fetching or embedding file contents", () => {
  const { html } = replayMedia({ output: [{ type: "message", content: [
    { type: "output_text", artifact_id: "report", mime_type: "application/pdf" },
    { type: "output_text", artifact_id: "unknown" },
    { type: "output_text", artifact_id: "drawing", mime_type: "image/svg+xml",
      image_url: "https://example.invalid/drawing" },
  ] }] });
  expect(html?.match(/<button/g)).toHaveLength(3);
  expect(html).toContain("下载 report");
  expect(html?.match(/draggable="true"/g)).toHaveLength(3);
  expect(html).toContain("下载附件 · application/pdf");
  expect(html).toContain("application/octet-stream");
  expect(html).toContain("image/svg+xml");
  expect(html).not.toMatch(/src=|href=|example.invalid/);
});
