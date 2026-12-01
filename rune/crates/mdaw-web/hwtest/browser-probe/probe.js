// Probe: reports what this browser supports and how far the page gets (see probe.py).
(() => {
  const send = (kind, data) => {
    try {
      fetch('/__log', { method: 'POST', keepalive: true, body: JSON.stringify({ t: Math.round(performance.now()), kind, data }) });
    } catch {}
  };
  const text = (x) => (x && (x.stack || x.message)) || String(x);
  addEventListener('error', (e) => send('error', `${e.message} @${e.filename}:${e.lineno}`));
  addEventListener('unhandledrejection', (e) => send('rejection', text(e.reason)));
  for (const k of ['error', 'warn']) {
    const o = console[k];
    console[k] = (...a) => { send('console.' + k, a.map(text).join(' ')); o.apply(console, a); };
  }
  const Orig = window.AudioWorkletNode;
  if (Orig) {
    window.AudioWorkletNode = class extends Orig {
      constructor(...a) {
        super(...a);
        const where = a[0] instanceof OfflineAudioContext ? 'offline' : 'live';
        this.port.addEventListener('message', (e) => { if (e.data?.__probe) send(`worklet (${where})`, e.data.__probe); });
        this.port.start?.();
        this.addEventListener('processorerror', (e) => send(`processorerror (${where})`, text(e.message || e)));
      }
    };
  }
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const debug = () => { try { const d = window.mdawAudio.debug(); return typeof d === "string" ? JSON.parse(d) : d; } catch (e) { return 'debug failed: ' + text(e); } };
  const P = new URLSearchParams(location.search);

  let raf = 0;
  const frame = () => { raf++; requestAnimationFrame(frame); };
  requestAnimationFrame(frame);
  let ticks = 0;
  const ticker = setInterval(() => {
    const c = document.querySelector('canvas');
    const a = window.mdawAudio;
    const d = a ? debug() : null;
    send('tick', { vis: document.visibilityState, focus: document.hasFocus(), raf, canvas: c ? `${c.width}x${c.height}` : null,
      ctx: a?.ctx?.state, node: !!a?.node, engine: d?.engine, quanta: d?.quanta, out: a?.ctx?.outputLatency, active: navigator.userActivation?.hasBeenActive });
    if (++ticks >= 12) clearInterval(ticker);
    // A hidden tab gets no animation frames; see whether these events make the app poll.
    if (P.has('nudge')) for (const type of ['resize', 'focus', 'pointermove']) window.dispatchEvent(new Event(type));
  }, 3000);

  addEventListener('load', async () => {
    send('browser', {
      ua: navigator.userAgent,
      crossOriginIsolated: self.crossOriginIsolated,
      webgpu: !!navigator.gpu,
      sharedArrayBuffer: typeof SharedArrayBuffer,
      jspi: typeof WebAssembly.Suspending,
      audioWorklet: typeof AudioWorkletNode,
      setSinkId: 'setSinkId' in AudioContext.prototype,
      outputLatency: 'outputLatency' in AudioContext.prototype,
      selectAudioOutput: !!navigator.mediaDevices?.selectAudioOutput,
      webMidi: !!navigator.requestMIDIAccess,
      activation: navigator.userActivation?.hasBeenActive,
    });
    await sleep(4000);
    const canvas = document.querySelector('canvas');
    send('page', {
      status: document.querySelector('#status')?.textContent ?? '(removed: the app started)',
      canvas: canvas ? `${canvas.width}x${canvas.height}` : null,
      threads: typeof window.mdawAudio !== 'undefined' ? undefined : 'no mdawAudio',
    });
    if (document.querySelector('#status')) return;

    // The page starts its audio on the first key or pointer event. A synthetic one runs the same
    // code; without a real gesture the context may stay suspended.
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift' }));
    await sleep(4000);
    const a = window.mdawAudio;
    const live = () => ({
      state: a.ctx?.state, rate: a.ctx?.sampleRate, base: a.ctx?.baseLatency, out: a.ctx?.outputLatency,
      sinkId: a.ctx?.sinkId, node: !!a.node, defaultOut: a.defaultOut, outChannels: a.outChannels, debug: debug(),
    });
    send('audio after start', live());
    await sleep(2000);
    send('audio 2 s later', live());

    const app = await import('./app.js');
    for (let i = 0; i < 40 && debug().engine !== 'audio thread' && typeof app.audio_engine_attach === 'function'; i++) await sleep(500);
    send('engine before offline check', debug().engine);
    if (typeof app.audio_engine_attach !== 'function') { send('done', 'main-thread build'); return; }
    if (a.ctx?.state === 'running' && !P.has('offline')) { send('done', 'live context runs; offline check skipped'); return; }
    // The live context is suspended: render the engine in an offline context instead. Same
    // worklet, same shared memory, another (non-realtime) rendering thread.
    try {
      if (a.ctx?.state === 'running') await a.ctx.suspend();
      const before = debug();
      const [module, memory] = app.audio_engine_handles();
      const rate = a.ctx?.sampleRate || 44100;
      const off = new OfflineAudioContext(2, rate, rate);
      await off.audioWorklet.addModule('./engine-worklet.js');
      const id = app.audio_engine_attach();
      const node = new AudioWorkletNode(off, 'mdaw-engine', {
        numberOfInputs: 1, numberOfOutputs: 1, outputChannelCount: [2],
        channelCount: 2, channelCountMode: 'explicit', channelInterpretation: 'discrete',
        processorOptions: { module, memory, id, pair: 0 },
      });
      node.connect(off.destination);
      const t0 = performance.now();
      const buf = await off.startRendering();
      const ms = performance.now() - t0;
      let peak = 0, bad = 0;
      for (let c = 0; c < buf.numberOfChannels; c++) for (const v of buf.getChannelData(c)) { if (!Number.isFinite(v)) bad++; peak = Math.max(peak, Math.abs(v)); }
      await sleep(300);
      const after = debug();
      send('offline render', { id, frames: buf.length, ms: Math.round(ms), peak, notFinite: bad, quantaBefore: before.quanta, quantaAfter: after.quanta, engine: after.engine });
    } catch (e) {
      send('offline render FAILED', text(e));
    }
    send('done', 'ok');
  });
})();
