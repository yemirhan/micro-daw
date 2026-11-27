// micro-daw web spike: plays the blocks the app renders on the main thread (`web_audio.rs`)
// from a FIFO, and asks the page for more every ~10 ms. Underruns rebuffer; a FIFO past MAX
// frames drops its oldest audio (the UI clock and the audio clock drift apart slowly).
const PRE = 2048; // frames buffered before playback (re)starts (~43 ms at 48 kHz)
const MAX = 9600; // most frames kept (~200 ms)
const ASK_EVERY = 512;

class MdawOut extends AudioWorkletProcessor {
  constructor() {
    super();
    this.q = [];
    this.off = 0;
    this.len = 0;
    this.playing = false;
    this.since = 0;
    this.underruns = 0;
    this.port.onmessage = (e) => {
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
    const L = outputs[0][0];
    const R = outputs[0][1] ?? L;
    const n = L.length;
    let i = 0;
    if (!this.playing && this.len >= PRE) this.playing = true;
    if (this.playing) {
      while (i < n && this.q.length) {
        const [a, b] = this.q[0];
        const k = Math.min(n - i, a.length - this.off);
        L.set(a.subarray(this.off, this.off + k), i);
        R.set(b.subarray(this.off, this.off + k), i);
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
    L.fill(0, i);
    if (R !== L) R.fill(0, i);
    this.since += n;
    if (this.since >= ASK_EVERY) {
      this.since = 0;
      this.port.postMessage({ queued: this.len, underruns: this.underruns });
    }
    return true;
  }
}

registerProcessor('mdaw-out', MdawOut);
