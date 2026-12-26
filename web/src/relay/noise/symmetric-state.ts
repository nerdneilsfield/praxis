// Modified by Praxis to support Noise NKpsk2 (see NOTICE).
import { sha256 } from "@noble/hashes/sha2.js";
import { hkdf } from "@noble/hashes/hkdf.js";
import { CipherState } from "./cipher-state.js";

/** Noise spec §5.2 SymmetricState for SHA256 (HASHLEN 32). */

const HASHLEN = 32;
const EMPTY = new Uint8Array(0);

export class SymmetricState {
  readonly cipher = new CipherState();
  private ck: Uint8Array;
  private h: Uint8Array;

  constructor(protocolName: string) {
    const name = new TextEncoder().encode(protocolName);
    if (name.byteLength <= HASHLEN) {
      this.h = new Uint8Array(HASHLEN);
      this.h.set(name);
    } else {
      this.h = sha256(name);
    }
    this.ck = this.h.slice();
    this.cipher.initializeKey(null);
  }

  mixKey(inputKeyMaterial: Uint8Array): void {
    this.deriveKey(inputKeyMaterial, false);
  }

  mixKeyAndHash(psk: Uint8Array): void {
    this.deriveKey(psk, true);
  }

  private deriveKey(input: Uint8Array, mixHash: boolean): void {
    const material = hkdf(sha256, input, this.ck, EMPTY, (mixHash ? 3 : 2) * HASHLEN);
    this.ck.fill(0);
    this.ck = material.slice(0, HASHLEN);
    if (mixHash) this.mixHash(material.subarray(HASHLEN, 2 * HASHLEN));
    this.cipher.clear();
    this.cipher.initializeKey(material.slice(-HASHLEN));
    material.fill(0);
  }

  mixHash(data: Uint8Array): void {
    this.h = sha256(concat(this.h, data));
  }

  handshakeHash(): Uint8Array {
    return this.h.slice();
  }

  encryptAndHash(plaintext: Uint8Array): Uint8Array {
    const ciphertext = this.cipher.encryptWithAd(this.h, plaintext);
    this.mixHash(ciphertext);
    return ciphertext;
  }

  decryptAndHash(ciphertext: Uint8Array): Uint8Array {
    const plaintext = this.cipher.decryptWithAd(this.h, ciphertext);
    this.mixHash(ciphertext);
    return plaintext;
  }

  split(): [CipherState, CipherState] {
    const material = hkdf(sha256, EMPTY, this.ck, EMPTY, 2 * HASHLEN);
    const c1 = new CipherState();
    const c2 = new CipherState();
    c1.initializeKey(material.slice(0, HASHLEN));
    c2.initializeKey(material.slice(HASHLEN));
    material.fill(0);
    this.ck.fill(0);
    this.cipher.clear();
    return [c1, c2];
  }
}

export function concat(...parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  const total = parts.reduce((sum, part) => sum + part.byteLength, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.byteLength;
  }
  return out;
}
