export interface NativeStatus {
  generation: number;
  track: number;
  loaded: number;
  running: number;
  playing: number;
  playIntent: number;
  focusLost: number;
  mode: number;
  estimatedDrains: number;
  skipped: number;
  integrity: number;
  sourceRate: number;
  sourceBits: number;
  sourceChannels: number;
  sourceFloat: number;
  lossy: number;
  outputRate: number;
  outputBits: number;
  outputFloat: number;
  fileRate: number;
  fileBits: number;
  fileChannels: number;
  readRate: number;
  readChannels: number;
  readSample: number;
  streamId: number;
  streamEffect: number;
  fileBytes: number;
  positionMs: number;
  durationMs: number;
  underruns: number;
  queued: number;
  mp3Shortfall: number;
  mp3Trailing: number;
  error: string;
  diagnostic: string;
}

export interface PcmWindow {
  pcm: Float32Array;
  rate: number;
}

export const setResolver: (open: (generation: number, track: number) => number, changed: () => void) => void;
export const clearResolver: () => void;
export const leaseFd: (fd: number) => number;
export const play: (generation: number, count: number, track: number) => void;
export const command: (kind: number, value: number) => void;
export const snapshot: () => NativeStatus;
export const visual: () => PcmWindow | undefined;
export const analyze: (pcm: Float32Array, rate: number) => number[];
export const peakRss: () => number;
