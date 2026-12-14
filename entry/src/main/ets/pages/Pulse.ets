import { ComponentActive, ComponentInactive } from '@kit.ArkUI';
import * as native from 'libqy.so';
import { trace } from '../model/Trace';

@Component
export struct Pulse {
  @Prop @Watch('sync') motionAllowed: boolean;
  @Prop @Watch('sync') playing: boolean;
  @Prop @Watch('reset') identity: string;
  @Prop @Watch('draw') tint: string;
  /** A second colour from the cover, for the particles' colour range. */
  @Prop ambient: string = '#27262C';
  /** 'line' (default) or 'particles'. Both are driven by the same band levels. */
  @Prop @Watch('reset') look: string = 'line';
  /** Particles per second for the low, mid and high band emitters. */
  @State private rates: number[] = [0, 0, 0];
  /** Slow average of each band, so a rise above it (a beat, an attack) shows as a burst. */
  private averages: number[] = [0, 0, 0];
  @State private span: number = 0;
  private canvas: CanvasRenderingContext2D = new CanvasRenderingContext2D(new RenderingContextSettings(true));
  private ready: boolean = false;
  private active: boolean = true;
  private epoch: number = 0;
  private timer: number = -1;
  private lastSample: number = 0;
  private received: number = 0;
  private empty: number = 0;
  private fft: number = 0;
  private fallback: number = 0;
  private lastReport: number = 0;

  private report(): void {
    if (this.received + this.empty > 0) {
      AppStorage.setOrCreate('qyPulseReport', 'PCM ' + this.received + ' / 暂无新帧 ' + this.empty +
        ' / FFT ' + this.fft + ' / 仅波形 ' + this.fallback);
    }
  }
  private points: number[] = new Array<number>(36).fill(0);
  private targets: number[] = new Array<number>(36).fill(0);

  @ComponentActive
  resumeView(): void {
    this.active = true;
    this.sync();
  }

  @ComponentInactive
  suspendView(): void {
    this.active = false;
    this.sync();
  }

  aboutToDisappear(): void {
    this.report();
    this.ready = false;
    this.suspendView();
  }

  private stopClock(): void {
    if (this.timer !== -1) {
      clearInterval(this.timer);
      this.timer = -1;
    }
  }

  private reset(): void {
    this.epoch++;
    this.lastSample = 0;
    this.report();
    this.received = 0;
    this.empty = 0;
    this.fft = 0;
    this.fallback = 0;
    this.points.fill(0);
    this.targets.fill(0);
    this.averages = [0, 0, 0];
    this.draw();
  }

  private sync(): void {
    const visible = this.ready && this.motionAllowed && this.active;
    native.command(7, visible && this.playing ? 1 : 0);
    if (!visible) {
      this.stopClock();
      this.reset();
      return;
    }
    if (!this.playing) {
      this.epoch++;
      this.targets.fill(0);
    } else if (this.timer === -1) {
      this.lastSample = 0;
      this.timer = setInterval(() => this.frame(), 33);
    }
  }

  // The band levels come with the window from the native side (a 512-point
  // FFT in Rust, tens of microseconds), so there is no worker to fail.
  private sample(): void {
    const data = native.visual();
    if (data === undefined) {
      this.empty++;
      this.targets = this.targets.map((v: number) => v * 0.52);
      return;
    }
    this.received++;
    const next = trace(data.pcm);
    const bands = data.bands;
    if (next[3] > 0 && bands.length === 4 && bands[3] > 0 &&
      bands.every((v: number) => Number.isFinite(v))) {
      this.fft++;
      for (let i = 0; i < 3; i++) { next[i] = bands[i]; }
    } else if (next[3] > 0) {
      this.fallback++;
      for (let i = 0; i < 3; i++) { next[i] = this.targets[i] * 0.8; }
    }
    this.targets = next;
  }

  private frame(): void {
    if (this.playing && Date.now() - this.lastSample >= 95) {
      this.lastSample = Date.now();
      this.sample();
    }
    if (Date.now() - this.lastReport >= 2000) {
      this.lastReport = Date.now();
      this.report();
    }
    let peak = 0;
    for (let i = 0; i < this.points.length; i++) {
      const weight = i === 0 && this.playing ? 0.19 : 0.36;
      this.points[i] += (this.targets[i] - this.points[i]) * weight;
      peak = Math.max(peak, Math.abs(this.points[i]));
    }
    if (!this.playing && peak < 0.003) {
      this.stopClock();
      this.points.fill(0);
    }
    this.draw();
  }

  private draw(): void {
    if (!this.ready) {
      return;
    }
    if (this.look === 'particles') {
      this.emit();
      return;
    }
    const c = this.canvas;
    const w = c.width;
    const y = c.height / 2;
    c.clearRect(0, 0, w, 2 * y);
    const ink = c.createLinearGradient(0, 0, w, 0);
    ink.addColorStop(0, '#00FFFFFF');
    ink.addColorStop(0.18, this.tint);
    ink.addColorStop(0.82, this.tint);
    ink.addColorStop(1, '#00FFFFFF');
    c.strokeStyle = ink;
    const v = this.points;
    const power = Math.sqrt(Math.max(0, v[3]));
    for (let layer = -2; layer <= 2; layer++) {
      if (layer !== 0 && power < 0.005) { continue; }
      c.beginPath();
      c.moveTo(0, y);
      c.lineWidth = layer === 0 ? 1.6 : 1;
      c.globalAlpha = layer === 0 ? (0.45 + power * 0.41 + v[2] * 0.14) : (0.64 - Math.abs(layer) * 0.15) * power;
      let lastX = 0;
      let lastY = y;
      for (let j = 0; j < 32; j++) {
        const x = w * (j + 1) / 33;
        const sample = v[j + 4];
        const warp = sample * (1.2 + v[1] * 0.32 - 0.18 * Math.abs(layer)) +
          layer * (0.12 + v[0] * 0.24);
        const nextY = y - Math.max(-0.94, Math.min(0.94, warp)) * Math.sqrt(Math.sin(Math.PI * x / w)) * Math.sqrt(power) * y;
        c.quadraticCurveTo(lastX, lastY, (x + lastX) / 2, (nextY + lastY) / 2);
        lastX = x;
        lastY = nextY;
      }
      c.quadraticCurveTo(lastX, lastY, w, y);
      c.stroke();
    }
    c.globalAlpha = 1;
  }

  // Each band drives its emitter: a steady trickle from its level, and a burst
  // when it rises above its own recent average (beats, attacks). Nothing is
  // emitted in silence or while paused. Only changed rates are written back.
  private emit(): void {
    const v = this.points;
    const power = Math.sqrt(Math.max(0, v[3]));
    const base = [10, 14, 18];
    const burst = [140, 170, 200];
    let changed = false;
    const next = this.rates.slice();
    for (let i = 0; i < 3; i++) {
      const level = power < 0.02 ? 0 : Math.max(0, Math.min(1, v[i]));
      const rise = Math.max(0, level - this.averages[i] - 0.03);
      this.averages[i] += (level - this.averages[i]) * 0.06;
      const rate = level === 0 ? 0 : Math.round(level * level * base[i] * 4 + rise * burst[i]);
      if (Math.abs(rate - next[i]) >= 2 || (rate === 0) !== (next[i] === 0)) {
        next[i] = rate;
        changed = true;
      }
    }
    if (changed) {
      this.rates = next;
    }
  }

  private emitters(): EmitterProperty[] {
    const width = Math.max(1, this.span);
    return [0, 1, 2].map((i: number): EmitterProperty => ({
      index: i, emitRate: this.rates[i],
      position: { x: width * 0.06, y: 88 }, size: { width: width * 0.88, height: 6 }
    }));
  }

  build() {
    if (this.look === 'particles') {
      Particle({ particles: [
        {
          // Low band: large, slow, cover colours.
          emitter: {
            particle: { type: ParticleType.POINT, config: { radius: 3.2 }, count: 160, lifetime: 2200, lifetimeRange: 500 },
            emitRate: 0, shape: ParticleEmitterShape.RECTANGLE
          },
          color: { range: [this.tint, this.ambient] },
          opacity: { range: [0.7, 0.9], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 0.9, to: 0, startMillis: 300, endMillis: 2200, curve: Curve.EaseIn }] } },
          scale: { range: [0.8, 1.3], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 1.3, to: 0.4, startMillis: 0, endMillis: 2200, curve: Curve.EaseOut }] } },
          velocity: { speed: [10, 30], angle: [255, 285] }
        },
        {
          // Mid band: the cover's accent towards warm white.
          emitter: {
            particle: { type: ParticleType.POINT, config: { radius: 2.0 }, count: 200, lifetime: 1500, lifetimeRange: 300 },
            emitRate: 0, shape: ParticleEmitterShape.RECTANGLE
          },
          color: { range: [this.tint, '#FFE6C7'] },
          opacity: { range: [0.75, 0.95], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 0.95, to: 0, startMillis: 200, endMillis: 1500, curve: Curve.EaseIn }] } },
          scale: { range: [0.7, 1.2], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 1.2, to: 0.3, startMillis: 0, endMillis: 1500, curve: Curve.EaseOut }] } },
          velocity: { speed: [30, 60], angle: [240, 300] }
        },
        {
          // High band: small, fast sparks, cool white.
          emitter: {
            particle: { type: ParticleType.POINT, config: { radius: 1.1 }, count: 240, lifetime: 900, lifetimeRange: 200 },
            emitRate: 0, shape: ParticleEmitterShape.RECTANGLE
          },
          color: { range: ['#FFFFFF', '#BFE3FF'] },
          opacity: { range: [0.8, 1.0], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 1.0, to: 0, startMillis: 100, endMillis: 900, curve: Curve.EaseIn }] } },
          scale: { range: [0.6, 1.4], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 1.4, to: 0.2, startMillis: 0, endMillis: 900, curve: Curve.Linear }] } },
          velocity: { speed: [60, 110], angle: [225, 315] }
        }
      ] }).width('100%').height(96).emitter(this.emitters())
        .onAreaChange((_old: Area, area: Area) => { this.span = Number(area.width); })
        .onAppear(() => {
          this.ready = true;
          this.sync();
        })
        .onDisAppear(() => { this.ready = false; })
    } else {
      Canvas(this.canvas).width('100%').height(50).onReady(() => {
        this.ready = true;
        this.sync();
        this.draw();
      })
    }
  }
}
