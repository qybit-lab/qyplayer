import { audio } from '@kit.AudioKit';

// Do not use the default route, other apps' devices or advertised sample rates
// as evidence of what this renderer is using. No names or addresses are stored.
function deviceLabel(type: audio.DeviceType): string {
  switch (type) {
    case audio.DeviceType.SPEAKER: return '手机扬声器';
    case audio.DeviceType.EARPIECE: return '手机听筒';
    case audio.DeviceType.WIRED_HEADPHONES:
    case audio.DeviceType.WIRED_HEADSET: return '有线耳机';
    case audio.DeviceType.BLUETOOTH_A2DP: return '蓝牙 · A2DP';
    case audio.DeviceType.BLUETOOTH_SCO: return '蓝牙 · SCO';
    case audio.DeviceType.USB_HEADSET:
    case audio.DeviceType.USB_DEVICE: return 'USB 音频';
    case audio.DeviceType.HDMI: return 'HDMI';
    case audio.DeviceType.DISPLAY_PORT: return '显示器音频';
    case audio.DeviceType.NEARLINK: return '星闪音频';
    case audio.DeviceType.HEARING_AID: return '助听设备';
    case audio.DeviceType.REMOTE_CAST:
    case audio.DeviceType.REMOTE_DAUDIO: return '远端音频';
    default: return '';
  }
}

// Transport labels describe the matched renderer. A2DP alone never identifies
// the current encoder. No extra Bluetooth identity permission is needed.
export function routeBadge(label: string): string {
  if (label.includes(' + ')) { return '多设备'; }
  if (label.includes('A2DP')) { return 'A2DP'; }
  if (label.includes('SCO')) { return 'SCO'; }
  if (label.includes('USB')) { return 'USB'; }
  if (label === '手机扬声器') { return '扬声器'; }
  if (label === '手机听筒') { return '听筒'; }
  if (label.includes('有线')) { return '有线'; }
  if (label.includes('星闪')) { return '星闪'; }
  return label || '未报告';
}

export function compactRouteBadge(label: string): string {
  return label.includes('蓝牙') || label.includes('USB') || label.includes('星闪') ? routeBadge(label) : '';
}

export function pcmBadge(sample: number): string {
  if (sample === 1) { return 'PCM16'; }
  if (sample === 2) { return 'PCM24'; }
  if (sample === 3) { return 'PCM32'; }
  if (sample === 4) { return 'F32'; }
  return '—';
}

export class Route {
  private manager?: audio.AudioStreamManager;
  private spatial?: audio.AudioSpatializationManager;
  private current: number = 0;
  private serial: number = 0;
  private retry: number = -1;
  private label: string = '';

  private publish(value: string): void {
    // Two different headsets may share a transport label and stream id.
    if (value && this.spatial !== undefined) {
      try {
        this.spatialChanged(this.spatial.isSpatializationEnabledForCurrentDevice());
      } catch (_) {
        this.spatialChanged(false);
      }
    }
    if (value !== this.label) {
      this.label = value;
      AppStorage.setOrCreate('qyRoute', value);
    }
  }

  private find(infos: audio.AudioRendererChangeInfoArray): string {
    const labels: string[] = [];
    for (const item of infos) {
      if (item.streamId !== this.current) { continue; }
      for (const device of item.deviceDescriptors) {
        const label = deviceLabel(device.deviceType);
        if (label && !labels.includes(label)) { labels.push(label); }
      }
    }
    return labels.join(' + ');
  }

  private changed = (infos: audio.AudioRendererChangeInfoArray): void => {
    if (!this.current) { return; }
    const label = this.find(infos);
    const serial = ++this.serial;
    clearTimeout(this.retry);
    if (label) {
      this.publish(label);
    } else {
      // Some platform notifications contain only the modified stream.
      this.query(serial, 0);
    }
  };

  start(): void {
    try {
      // Since API 26.0.0 device types added in API 20 or later are reported
      // anonymized (NearLink appears as a Bluetooth type such as SCO) unless
      // the app declares that it recognizes them.
      audio.getAudioManager().getRoutingManager().declareDeviceTypesCompatibility([
        audio.DeviceType.NEARLINK, audio.DeviceType.HEARING_AID
      ]);
    } catch (_) {
      // Without the declaration the route label may be a legacy type.
    }
    // System spatial audio changes the sound; tell the listener when it is on.
    try {
      this.spatial = audio.getAudioManager().getSpatializationManager();
      AppStorage.setOrCreate('qySpatial', this.spatial.isSpatializationEnabledForCurrentDevice());
      this.spatial.on('spatializationEnabledChangeForCurrentDevice', this.spatialChanged);
    } catch (_) {
      this.spatial = undefined;
      AppStorage.setOrCreate('qySpatial', false);
    }
    try {
      this.manager = audio.getAudioManager().getStreamManager();
      this.manager.on('audioRendererChange', this.changed);
    } catch (_) {
      // Device identity is optional and must never prevent audio startup.
    }
  }

  private async query(serial: number, attempt: number): Promise<void> {
    if (!this.manager || serial !== this.serial || !this.current) { return; }
    try {
      const infos = await this.manager.getCurrentAudioRendererInfoArray();
      if (serial !== this.serial) { return; }
      const label = this.find(infos);
      this.publish(label);
      if (!label && attempt < 3) {
        this.retry = setTimeout(() => { this.query(serial, attempt + 1); }, 200 * (attempt + 1));
      }
    } catch (_) {
      if (serial === this.serial) { this.publish(''); }
    }
  }

  update(id: number, force: boolean = false): void {
    if (!force && id === this.current) { return; }
    clearTimeout(this.retry);
    if (id !== this.current) { this.publish(''); }
    this.current = id;
    this.query(++this.serial, 0);
  }

  private spatialChanged = (enabled: boolean): void => {
    AppStorage.setOrCreate('qySpatial', enabled);
  };

  stop(): void {
    try {
      this.spatial?.off('spatializationEnabledChangeForCurrentDevice', this.spatialChanged);
    } catch (_) {}
    this.spatial = undefined;
    this.update(0, true);
    try {
      this.manager?.off('audioRendererChange', this.changed);
    } catch (_) {}
    this.manager = undefined;
  }
}
