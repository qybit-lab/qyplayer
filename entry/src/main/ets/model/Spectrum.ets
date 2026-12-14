import { analyze } from './Analysis';

// TaskPool adds the frequency bands independently of the waveform. FAST
// failure must not turn a valid PCM trace into silence.
@Concurrent
export function spectrum(pcm: Float32Array, rate: number): number[] {
  return analyze(pcm, rate);
}
