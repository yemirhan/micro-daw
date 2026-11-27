// micro-daw web spike.
//
// `mdaw-out` plays the blocks the app renders on the main thread (`web_audio.rs`) from a FIFO
// and asks the page for more every ~10 ms. Underruns rebuffer; a FIFO past MAX frames drops its
// oldest audio (the UI clock and the audio clock drift apart slowly). The mix goes to one pair
// of the node's channels (Settings → Audio → Output channels); the others stay silent.
//
// `mdaw-in` interleaves the input stream's channels and posts them in blocks of BLOCK frames.
const PRE = 2048; // frames buffered before playback (re)starts (~43 ms at 48 kHz)
const MAX = 9600; // most frames kept (~200 ms)
const ASK_EVERY = 512;
const BLOCK = 512;

class MdawOut extends AudioWorkletProcessor {
  constructor() {
    super();
    this.q = [];
    this.off = 0;
    this.len = 0;
    this.playing = false;
    this.since = 0;
    this.underruns = 0;
    this.pair = 0;
    this.port.onmessage = (e) => {
      if (!Array.isArray(e.data)) {
        if (typeof e.data.pair === 'number') this.pair = e.data.pair;
        return;
      }
      const [l, r] = e.data;
      this.q.push([l, r]);
      this.len += l.length;
      while (this.len > MAX && this.q.length > 1) {
        const [a] = this.q.shift();
        this.len -= a.length - this.off;
        this.off = 0;
      }
    };
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    for (const ch of out) ch.fill(0);
    const base = Math.min(this.pair, Math.max(0, out.length - 2));
    const L = out[base];
    const R = out[base + 1] ?? L;
    const n = L.length;
    let i = 0;
    if (!this.playing && this.len >= PRE) this.playing = true;
    if (this.playing) {
      while (i < n && this.q.length) {
        const [a, b] = this.q[0];
        const k = Math.min(n - i, a.length - this.off);
        L.set(a.subarray(this.off, this.off + k), i);
        if (R !== L) R.set(b.subarray(this.off, this.off + k), i);
        i += k;
        this.off += k;
        this.len -= k;
        if (this.off >= a.length) {
          this.q.shift();
          this.off = 0;
        }
      }
      if (i < n) {
        this.playing = false;
        this.underruns++;
      }
    }
    this.since += n;
    if (this.since >= ASK_EVERY) {
      this.since = 0;
      this.port.postMessage({ queued: this.len, underruns: this.underruns });
    }
    return true;
  }
}

class MdawIn extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.channels = options.processorOptions.channels;
    this.buf = new Float32Array(BLOCK * this.channels);
    this.at = 0;
    this.port.onmessage = (e) => {
      if (e.data === 'stop') this.stopped = true;
    };
  }

  process(inputs) {
    if (this.stopped) return false;
    const input = inputs[0];
    const ch = this.channels;
    const n = input[0]?.length ?? 128;
    for (let f = 0; f < n; f++) {
      for (let c = 0; c < ch; c++) this.buf[this.at * ch + c] = input[c]?.[f] ?? 0;
      if (++this.at === BLOCK) {
        this.port.postMessage(this.buf, [this.buf.buffer]);
        this.buf = new Float32Array(BLOCK * ch);
        this.at = 0;
      }
    }
    return true;
  }
}

registerProcessor('mdaw-out', MdawOut);
registerProcessor('mdaw-in', MdawIn);
