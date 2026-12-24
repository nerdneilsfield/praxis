import { useEffect, useState } from "react";

export function useHighlighter(enabled: boolean) {
  const [hljs, setHljs] = useState<typeof import("./hljs").hljs>();
  useEffect(() => {
    if (!enabled || hljs) return;
    void import("./hljs").then(
      (mod) => setHljs(mod.hljs),
      () => { /* Keep the plain text visible if the chunk fails to load. */ },
    );
  }, [enabled, hljs]);
  return hljs;
}
