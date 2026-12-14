import { taskpool } from '@kit.ArkTS';
import { ComponentActive, ComponentInactive } from '@kit.ArkUI';
import * as native from 'libqy.so';
import { trace } from '../model/Trace';
import { spectrum } from '../model/Spectrum';

@Component
export struct Pulse {
  @Prop @Watch('sync') motionAllowed: boolean;
  @Prop @Watch('sync') playing: boolean;
  @Prop @Watch('reset') identity: string;
  @Prop @Watch('draw') tint: string;
  /** 'line' (default) or 'particles'. Both are driven by the same band levels. */
  @Prop @Watch('reset') look: string = 'line';
  /** Particles per second for the low, mid and high band emitters. */
  @State private rates: number[] = [0, 0, 0];
  @State private span: number = 0;
  private canvas: CanvasRenderingContext2D = new CanvasRenderingContext2D(new RenderingContextSettings(true));
  private ready: boolean = false;
  private active: boolean = true;
  private busy: boolean = false;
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

  private async sample(): Promise<void> {
    const data = native.visual();
    if (data === undefined) {
      this.empty++;
      this.targets = this.targets.map((v: number) => v * 0.52);
      return;
    }
    this.received++;
    // Always draw actual PCM. This is a bounded 512-sample drawing operation,
    // outside of both rendering callbacks. FFT stays in the TaskPool.
    const next = trace(data.pcm);
    if (next[3] > 0) {
      for (let i = 0; i < 3; i++) { next[i] = this.targets[i] * 0.8; }
    }
    this.targets = next;
    if (this.busy || next[3] === 0) { return; }
    this.busy = true;
    const epoch = this.epoch;
    try {
      const values = await taskpool.execute(new taskpool.Task(spectrum, data.pcm, data.rate)) as number[];
      if (epoch !== this.epoch || !this.playing) { return; }
      if (values.length === 4 && values[3] > 0 && values.every((v: number) => Number.isFinite(v))) {
        this.fft++;
        for (let i = 0; i < 3; i++) { next[i] = values[i]; }
      } else {
        this.fallback++;
      }
    } catch (_) {
      if (epoch === this.epoch) { this.fallback++; }
    } finally {
      this.busy = false;
    }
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

  // Each band's level sets its emitter's rate; nothing is emitted in silence
  // or while paused. Only changed rates are written back.
  private emit(): void {
    const v = this.points;
    const power = Math.sqrt(Math.max(0, v[3]));
    const scale = [26, 34, 42];
    let changed = false;
    const next = this.rates.slice();
    for (let i = 0; i < 3; i++) {
      const level = power < 0.02 ? 0 : Math.max(0, Math.min(1, v[i])) * Math.min(1, power * 1.6);
      const rate = Math.round(level * scale[i]);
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
      position: { x: width * 0.12, y: 58 }, size: { width: width * 0.76, height: 4 }
    }));
  }

  build() {
    if (this.look === 'particles') {
      Particle({ particles: [
        {
          emitter: {
            particle: { type: ParticleType.POINT, config: { radius: 2.6 }, count: 90, lifetime: 1900, lifetimeRange: 300 },
            emitRate: 0, shape: ParticleEmitterShape.RECTANGLE
          },
          color: { range: [this.tint, this.tint] },
          opacity: { range: [0.55, 0.75], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 0.75, to: 0, startMillis: 0, endMillis: 1900, curve: Curve.EaseIn }] } },
          velocity: { speed: [12, 24], angle: [258, 282] }
        },
        {
          emitter: {
            particle: { type: ParticleType.POINT, config: { radius: 1.7 }, count: 110, lifetime: 1300, lifetimeRange: 200 },
            emitRate: 0, shape: ParticleEmitterShape.RECTANGLE
          },
          color: { range: [this.tint, '#FFFFFF'] },
          opacity: { range: [0.6, 0.85], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 0.85, to: 0, startMillis: 0, endMillis: 1300, curve: Curve.EaseIn }] } },
          velocity: { speed: [28, 46], angle: [250, 290] }
        },
        {
          emitter: {
            particle: { type: ParticleType.POINT, config: { radius: 1.0 }, count: 130, lifetime: 850, lifetimeRange: 150 },
            emitRate: 0, shape: ParticleEmitterShape.RECTANGLE
          },
          color: { range: ['#FFFFFF', '#FFFFFF'] },
          opacity: { range: [0.55, 0.8], updater: { type: ParticleUpdater.CURVE,
            config: [{ from: 0.8, to: 0, startMillis: 0, endMillis: 850, curve: Curve.EaseIn }] } },
          velocity: { speed: [52, 80], angle: [240, 300] }
        }
      ] }).width('100%').height(64).emitter(this.emitters())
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
