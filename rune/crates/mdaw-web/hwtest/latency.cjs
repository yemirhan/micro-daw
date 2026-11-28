// Monitoring latency from one capture: cross-correlates input channel `a` with the looped-back
// output channel `b`. The input's noise is mostly mains hum (periodic: its correlation peaks
// every 20 ms), so both are high-passed at 4 kHz to leave the random hiss, which has one peak.
// usage: node latency.cjs file.wav a b
const { readWav } = require('./hw.cjs');

const highpass = (x, rate, fc) => { // two cascaded RBJ biquads
  const w0 = 2 * Math.PI * fc / rate, alpha = Math.sin(w0) / (2 * Math.SQRT1_2), c = Math.cos(w0);
  const b0 = (1 + c) / 2, b1 = -(1 + c), b2 = (1 + c) / 2, a0 = 1 + alpha, a1 = -2 * c, a2 = 1 - alpha;
  let y = x;
  for (let pass = 0; pass < 2; pass++) {
    const o = new Float64Array(y.length);
    let x1 = 0, x2 = 0, y1 = 0, y2 = 0;
    for (let i = 0; i < y.length; i++) {
      const v = (b0 * y[i] + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
      x2 = x1; x1 = y[i]; y2 = y1; y1 = v; o[i] = v;
    }
    y = o;
  }
  return y;
};

// { ms, corr } of the best lag, and of the best lag at least 3 ms away from it (a clear result
// has a much weaker runner-up).
exports.latency = (file, ca, cb) => {
  const w = readWav(file);
  const a = highpass(w.chans[ca - 1], w.rate, 4000), b = highpass(w.chans[cb - 1], w.rate, 4000);
  const skip = Math.floor(w.rate * 0.1), maxlag = Math.floor(w.rate * 0.5), len = a.length - maxlag - skip;
  let na = 0, nb = 0;
  for (let i = skip; i < skip + len; i++) { na += a[i] * a[i]; nb += b[i] * b[i]; }
  const corr = new Float64Array(maxlag);
  let best = 0;
  for (let k = 0; k < maxlag; k++) {
    let s = 0;
    for (let i = skip; i < skip + len; i++) s += a[i] * b[i + k];
    corr[k] = s / Math.sqrt(na * nb);
    if (Math.abs(corr[k]) > Math.abs(corr[best])) best = k;
  }
  let second = 0;
  for (let k = 0; k < maxlag; k++) if (Math.abs(k - best) > w.rate * 0.003 && Math.abs(corr[k]) > Math.abs(corr[second])) second = k;
  const ms = (k) => +(k / w.rate * 1000).toFixed(1);
  return { ms: ms(best), corr: +corr[best].toFixed(2), runnerUpMs: ms(second), runnerUpCorr: +corr[second].toFixed(2) };
};

if (require.main === module) console.log(JSON.stringify(exports.latency(process.argv[2], +process.argv[3], +process.argv[4])));
