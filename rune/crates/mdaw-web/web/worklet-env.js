// micro-daw web spike, shared-memory build: what the wasm-bindgen glue (app.js) expects from its
// global scope and an AudioWorkletGlobalScope does not have. Imported before app.js.
//
// The glue makes a TextDecoder and a TextEncoder when it loads. The engine's render call passes
// no strings; they are used for a panic message at most.
if (typeof globalThis.TextDecoder === 'undefined') {
  globalThis.TextDecoder = class {
    decode(bytes) {
      if (!bytes) return '';
      let out = '';
      for (let i = 0; i < bytes.length;) {
        const b = bytes[i++];
        let cp = 0xfffd;
        if (b < 0x80) cp = b;
        else if (b >= 0xc2 && b < 0xe0) cp = ((b & 0x1f) << 6) | (bytes[i++] & 0x3f);
        else if (b >= 0xe0 && b < 0xf0) cp = ((b & 0x0f) << 12) | ((bytes[i++] & 0x3f) << 6) | (bytes[i++] & 0x3f);
        else if (b >= 0xf0 && b < 0xf5) cp = ((b & 0x07) << 18) | ((bytes[i++] & 0x3f) << 12) | ((bytes[i++] & 0x3f) << 6) | (bytes[i++] & 0x3f);
        out += String.fromCodePoint(Math.min(cp, 0x10ffff));
      }
      return out;
    }
  };
}
if (typeof globalThis.TextEncoder === 'undefined') {
  globalThis.TextEncoder = class {
    encode(text) {
      const out = [];
      for (const ch of String(text)) {
        const cp = ch.codePointAt(0);
        if (cp < 0x80) out.push(cp);
        else if (cp < 0x800) out.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
        else if (cp < 0x10000) out.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
        else out.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 0x3f), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
      }
      return new Uint8Array(out);
    }
    encodeInto(text, view) {
      const bytes = this.encode(text);
      view.set(bytes.subarray(0, view.length));
      return { read: text.length, written: Math.min(bytes.length, view.length) };
    }
  };
}
