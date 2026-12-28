// Only rewrite the slots occupied by the visible group. Filtered and pinned
// neighbours keep their positions even when the group is interleaved.
export function moveInGroup<T>(order: T[], group: T[], from: T, to: T): T[] {
  const members = new Set(group);
  const next = order.filter((key) => members.has(key));
  const source = next.indexOf(from);
  const target = next.indexOf(to);
  if (source < 0 || target < 0 || source === target) return order;
  next.splice(source, 1);
  next.splice(target, 0, from);
  let index = 0;
  return order.map((key) => (members.has(key) ? next[index++] : key));
}

export function sortByTabOrder<T>(items: T[], order: string[], key: (item: T) => string): T[] {
  const rank = new Map(order.map((id, index) => [id, index]));
  return items.sort((a, b) => (rank.get(key(a)) ?? order.length) - (rank.get(key(b)) ?? order.length));
}
