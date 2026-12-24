export function fuzzyMatch(query: string, ...fields: (string | null | undefined)[]) {
  const needle = query.trim().toLowerCase();
  return fields.some((field) => {
    const value = (field ?? "").toLowerCase();
    let offset = 0;
    for (const char of needle) {
      const index = value.indexOf(char, offset);
      if (index < 0) return false;
      offset = index + char.length;
    }
    return true;
  });
}
