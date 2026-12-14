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
  /** OHAudio direct playback for this format and device: 2 supported, 1 not, 0 unknown. */
  direct: number;
  /** Increases with each playback problem; see noticeKind. */
  noticeSeq: number;
  noticeTrack: number;
  noticeKind: number;
  noticeValue: number;
  fileBytes: number;
  positionMs: number;
  durationMs: number;
  underruns: number;
  queued: number;
  mp3Shortfall: number;
  mp3Trailing: number;
  /** Underflows counted by the system audio service (all streams of this process). */
  systemUnderruns: number;
  /** Low-power (offload) path for this format and device: 2 yes, 1 no, 0 unknown. */
  offload: number;
  /** Least queued audio since the last play request in ms, -1 if not measured. */
  queueLowMs: number;
  error: string;
  diagnostic: string;
}

export interface PcmWindow {
  pcm: Float32Array;
  rate: number;
  /** Low, mid and high band levels and the RMS level of this window, each 0..1. */
  bands: number[];
}

export const setResolver: (open: (generation: number, track: number) => number, changed: () => void) => void;
export const clearResolver: () => void;
export const leaseFd: (fd: number) => number;
export const play: (generation: number, count: number, track: number) => void;
/** Paused at millis of a source at rate Hz; nothing opens until resumed. */
export const restore: (generation: number, count: number, track: number, millis: number, rate: number) => void;
export const command: (kind: number, value: number) => void;
export const snapshot: () => NativeStatus;
export const visual: () => PcmWindow | undefined;
export const peakRss: () => number;
