// micro-daw web spike.
//
// `mdaw-out` plays the blocks the app renders on the main thread (`web_audio.rs`) from a FIFO.
// Every REPORT_EVERY frames it tells the page how much is queued and how much it has received;
// the app then renders just enough to bring the queue back to its target, so the audio clock
// paces the engine and the queue (the latency) stays at the target. A dry queue plays silence
// and counts an underrun. The mix goes to one pair of the node's channels (Settings → Audio →
// Output channels); the others stay silent.
//
// `mdaw-in` interleaves the input stream's channels and posts them in blocks of
// `processorOptions.block` frames.
const MAX = 9600; // safety cap (~200 ms): past it the oldest audio is dropped
const REPORT_EVERY = 256;

class MdawOut extends AudioWorkletProcessor {
  constructor() {
    super();
    this.q = [];
    this.off = 0;
    this.len = 0;
    this.received = 0;
    this.dry = true;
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
      this.received += l.length;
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
      if (!this.dry && this.received > 0) this.underruns++;
      this.dry = true;
    } else {
      this.dry = false;
    }
    this.since += n;
    if (this.since >= REPORT_EVERY) {
      this.since = 0;
      this.port.postMessage({ queued: this.len, received: this.received, underruns: this.underruns });
    }
    return true;
  }
}

class MdawIn extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.channels = options.processorOptions.channels;
    this.block = options.processorOptions.block;
    this.buf = new Float32Array(this.block * this.channels);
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
      if (++this.at === this.block) {
        this.port.postMessage(this.buf, [this.buf.buffer]);
        this.buf = new Float32Array(this.block * ch);
        this.at = 0;
      }
    }
    return true;
  }
}

registerProcessor('mdaw-out', MdawOut);
registerProcessor('mdaw-in', MdawIn);
