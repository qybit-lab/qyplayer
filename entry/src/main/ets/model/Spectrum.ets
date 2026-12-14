import { analyze } from './Analysis';

// TaskPool adds the frequency bands (computed in Rust) independently of the
// waveform. An analysis failure must not turn a valid PCM trace into silence.
@Concurrent
export function spectrum(pcm: Float32Array, rate: number): number[] {
  return analyze(pcm, rate);
}
