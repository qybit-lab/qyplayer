// A 32-point preview of the signed PCM waveform. Sample peaks preserve
// quiet passages and transients. All scaling is display-only.
export function trace(pcm: Float32Array): number[] {
  const bins: number[] = [0, 0, 0, 0];
  let squares = 0;
  for (let i = 0; i < 32; i++) {
    let peak = 0;
    let average = 0;
    for (let k = i * 16; k < i * 16 + 16; k++) {
      const v = pcm[k];
      if (Math.abs(v) > Math.abs(peak)) { peak = v; }
      average += v;
      squares += v * v;
    }
    const value = 0.64 * average / 16 + 0.36 * peak;
    bins.push(Math.tanh(value * 5.5));
  }
  bins[3] = Math.min(1, Math.sqrt(squares / 512) * 3.5);
  return bins;
}
