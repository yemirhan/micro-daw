// micro-daw web spike, shared-memory build (build.sh --threads): the engine core on the audio
// thread.
//
// `mdaw-engine` instantiates the app's own wasm module here, on the page's (shared) memory, and
// calls the core once per render quantum (`audio_engine_process`: `web_audio/audio_thread.rs`).
// Nothing is queued: the input connected to the node is this quantum's input, the output is
// this quantum's output. The input and output samples are copied through views on the memory.
// The mix goes to one pair of the node's channels (Settings → Audio → Output channels).
import './worklet-env.js';
import { initSync, audio_engine_input, audio_engine_output, audio_engine_process } from './app.js';

const Q = 128;      // the engine's render quantum
const MAX_IN = 32;  // input channels the engine reads

class MdawEngine extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const { module, memory, id, pair } = options.processorOptions;
    // The second instance of the module (once per audio thread): its own stack and thread-local
    // storage, the page's memory. Its start function does not run here.
    initSync({ module, memory });
    this.id = id;
    this.pair = pair;
    // A grown memory keeps the old buffer valid for the addresses it had, so the views stay.
    this.input = new Float32Array(memory.buffer, audio_engine_input(), Q * MAX_IN);
    this.output = new Float32Array(memory.buffer, audio_engine_output(), Q * 2);
    this.port.onmessage = (e) => {
      if (typeof e.data.pair === 'number') this.pair = e.data.pair;
    };
  }

  process(inputs, outputs) {
    const input = inputs[0];
    const out = outputs[0];
    const channels = Math.min(input.length, MAX_IN);
    const base = Math.min(this.pair, Math.max(0, out.length - 2));
    const left = out[base];
    const right = out[base + 1];
    const frames = left.length;
    // The browser's quantum is the engine's (128 frames); a larger one is rendered in pieces.
    for (let at = 0; at < frames; at += Q) {
      const n = Math.min(Q, frames - at);
      for (let c = 0; c < channels; c++) this.input.set(input[c].subarray(at, at + n), c * Q);
      // False: the page replaced this node (another output device); the new one renders.
      if (!audio_engine_process(this.id, channels, n)) return false;
      left.set(this.output.subarray(0, n), at);
      if (right) right.set(this.output.subarray(Q, Q + n), at);
    }
    return true;
  }
}

registerProcessor('mdaw-engine', MdawEngine);
