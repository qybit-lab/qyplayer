import * as native from 'libqy.so';

// Load the Node-API module in the worker's own VM, outside the concurrent entry point.
export function analyze(pcm: Float32Array, rate: number): number[] {
  return native.analyze(pcm, rate);
}
