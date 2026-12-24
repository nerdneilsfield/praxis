const nativeBytes = Uint8Array as typeof Uint8Array & { fromBase64?: (text: string) => Uint8Array };

export function base64ToBytes(b64: string): Uint8Array {
  if (nativeBytes.fromBase64) return nativeBytes.fromBase64(b64);
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    bytes[i] = bin.charCodeAt(i);
  }
  return bytes;
}
