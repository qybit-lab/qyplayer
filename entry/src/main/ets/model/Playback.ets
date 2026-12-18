import { Route } from './Route';
import { common, wantAgent, WantAgent } from '@kit.AbilityKit';
import { audio } from '@kit.AudioKit';
import { avSession } from '@kit.AVSessionKit';
import { backgroundTaskManager } from '@kit.BackgroundTasksKit';
import { fileIo as fs, picker } from '@kit.CoreFileKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { BusinessError } from '@kit.BasicServicesKit';
import * as native from 'libqy.so';
import { NativeStatus } from 'libqy.so';
import { Library, readDetails, Track, TrackDetails } from './Library';
import { RestoredLibrary, SavedPlace, store } from './Store';
import { widget } from './Widget';
import { currentLine } from './Lyrics';

export enum Command {
  Pause = 0,
  Resume = 1,
  Previous = 2,
  Next = 3,
  Seek = 4,
  SetMode = 5,
  Stop = 6,
  Visual = 7
}

export enum PlayMode {
  Sequence = 0,
  Single = 1,
  Shuffle = 3
}

export function modeName(mode: number): string {
  if (mode === PlayMode.Shuffle) { return '随机播放'; }
  if (mode === PlayMode.Single) { return '单曲重复'; }
  return '顺序播放';
}

export function nextMode(mode: number): PlayMode {
  if (mode === PlayMode.Sequence) { return PlayMode.Shuffle; }
  if (mode === PlayMode.Shuffle) { return PlayMode.Single; }
  return PlayMode.Sequence;
}

function systemMode(mode: number): avSession.LoopMode {
  if (mode === PlayMode.Single) { return avSession.LoopMode.LOOP_MODE_SINGLE; }
  if (mode === PlayMode.Shuffle) { return avSession.LoopMode.LOOP_MODE_SHUFFLE; }
  return avSession.LoopMode.LOOP_MODE_SEQUENCE;
}

const DOMAIN: number = 0x0230;
const TAG: string = 'qyplayer';

/** Why a track could not be played, in words a listener can act on. */
export function problemText(kind: number, value: number): string {
  switch (kind) {
    case 1: return '无法读取文件，可能已被移动，或需要重新选择音乐目录';
    case 2: return '不是支持的音频格式';
    case 3: return '文件已损坏';
    case 4: return '文件不完整';
    case 5: return '超出本播放器支持的范围';
    case 6: return '当前输出设备不支持 ' + value / 1000 + ' kHz，无法按原规格播放';
    case 7: return '当前输出设备不支持这种声道或样本格式';
    case 8: return '音频输出出错';
    default: return '无法播放';
  }
}

export function directLabel(direct: number): string {
  if (direct === 2) { return '支持（实际通路未确认）'; }
  if (direct === 1) { return '未报告直通支持'; }
  return '未知';
}

/** Offload is used at the system's discretion, typically with the screen off. */
export function offloadLabel(offload: number): string {
  if (offload === 2) { return '支持（由系统决定何时使用，通常在熄屏时）'; }
  if (offload === 1) { return '不支持'; }
  return '未知';
}

export function streamEffectLabel(mode: number): string {
  if (mode === 1) { return '流音效已关闭'; }
  if (mode === 2) { return '流音效为系统默认'; }
  return '流音效未确认';
}

function describe(error: Object): string {
  const code = (error as BusinessError).code;
  // Exception messages can include a URI, media title or device name.
  return typeof code === 'number' ? String(code) : '未知错误码';
}

class Playback {
  private route: Route = new Route();
  private context?: common.UIAbilityContext;
  private session?: avSession.AVSession;
  private launch?: WantAgent;
  private preparing?: Promise<void>;
  private timer: number = -1;
  private listener?: (status: NativeStatus, details?: TrackDetails) => void;
  private epoch: number = 0;
  private queues: Map<number, Track[]> = new Map<number, Track[]>();
  private metadataKey: string = '';
  private detailRevision: number = 0;
  private publishedKey: string = '';
  private details?: TrackDetails;
  private foreground: boolean = false;
  private continuous: boolean = false;
  private taskBusy: boolean = false;
  private taskWanted: boolean = false;
  private taskRetryAt: number = 0;
  private systemMessage: string = '';
  private noticeSeen: number = 0;
  private placeSavedAt: number = 0;
  private placeKey: string = '';
  private lyricShown: string = '';
  private restored?: Promise<RestoredLibrary | undefined>;
  /** What happened to the system media session, for the diagnostics export. */
  private sessionLog: string = '';
  private sessionErrors: number = 0;
  private cardCalls: number = 0;
  private lastCard: string = '';

  /** Idempotent: a card button can start the app in the background before its window. */
  init(context: common.UIAbilityContext): void {
    if (this.context !== undefined) {
      return;
    }
    this.context = context;
    store.init(context);
    widget.init(context.filesDir);
    this.route.start();
    native.setResolver((generation: number, index: number): number => {
      const track = this.queues.get(generation)?.[index];
      if (track === undefined) {
        return -1;
      }
      let file: fs.File | undefined;
      try {
        file = fs.openSync(track.uri, fs.OpenMode.READ_ONLY);
        return native.leaseFd(file.fd);
      } catch (_) {
        return -1;
      } finally {
        if (file !== undefined) {
          try {
            fs.closeSync(file);
          } catch (_) {
            hilog.error(DOMAIN, TAG, 'Closing an authorized file failed');
          }
        }
      }
    }, () => {
      if (this.context !== undefined) {
        this.tick();
      }
    });
    this.restartTimer();
  }

  private async prepareSession(): Promise<void> {
    if (this.preparing === undefined) {
      this.preparing = this.createSession();
    }
    try {
      await this.preparing;
    } finally {
      this.preparing = undefined;
    }
  }

  private async createSession(): Promise<void> {
    const context = this.context;
    if (context === undefined || this.session !== undefined) {
      return;
    }
    let session: avSession.AVSession | undefined;
    try {
      this.launch = await wantAgent.getWantAgent({
        wants: [{ bundleName: context.abilityInfo.bundleName, abilityName: context.abilityInfo.name }],
        actionType: wantAgent.OperationType.START_ABILITY,
        requestCode: 0,
        actionFlags: [wantAgent.WantAgentFlags.UPDATE_PRESENT_FLAG]
      });
      session = await avSession.createAVSession(context, 'qyplayer', 'audio');
      session.on('play', () => this.command(Command.Resume));
      session.on('pause', () => this.command(Command.Pause));
      session.on('stop', () => this.command(Command.Stop));
      session.on('playNext', () => this.command(Command.Next));
      session.on('playPrevious', () => this.command(Command.Previous));
      session.on('seek', (time: number) => this.command(Command.Seek, time));
      session.on('setLoopMode', (mode: avSession.LoopMode) => {
        if (mode === avSession.LoopMode.LOOP_MODE_SINGLE) {
          this.command(Command.SetMode, PlayMode.Single);
        } else if (mode === avSession.LoopMode.LOOP_MODE_SHUFFLE) {
          this.command(Command.SetMode, PlayMode.Shuffle);
        } else if (mode === avSession.LoopMode.LOOP_MODE_SEQUENCE) {
          this.command(Command.SetMode, PlayMode.Sequence);
        }
      });
      await session.setLaunchAbility(this.launch);
      await session.setSupportedLoopModes([avSession.LoopMode.LOOP_MODE_SEQUENCE,
        avSession.LoopMode.LOOP_MODE_SHUFFLE, avSession.LoopMode.LOOP_MODE_SINGLE]);
      await session.activate();
      this.sessionLog = '已激活';
      try {
        // System desktop lyrics (API 23): the system draws the lines from the
        // metadata above; the user turns them on in the system controls.
        if (await avSession.isDesktopLyricSupported()) {
          await session.enableDesktopLyric(true);
        }
      } catch (_) {
        hilog.warn(DOMAIN, TAG, 'Desktop lyrics unavailable');
      }
      if (this.context !== context) {
        await session.destroy();
        return;
      }
      this.session = session;
    } catch (error) {
      try {
        await session?.destroy();
      } catch (_) {
        hilog.warn(DOMAIN, TAG, 'AVSession cleanup failed');
      }
      this.sessionLog = '创建失败 ' + describe(error);
      throw new Error('AVSession 初始化失败 ' + describe(error));
    }
  }

  observe(listener?: (status: NativeStatus, details?: TrackDetails) => void): void {
    this.listener = listener;
    if (listener !== undefined) {
      listener(native.snapshot(), this.details);
    }
  }

  setForeground(value: boolean): void {
    this.foreground = value;
    if (value) { this.route.update(native.snapshot().streamId, true); }
    if (!value) {
      this.command(Command.Visual, 0);
      this.rememberPlace(native.snapshot(), true);
    }
    this.restartTimer();
  }

  private restartTimer(): void {
    if (this.timer !== -1) {
      clearInterval(this.timer);
      this.timer = -1;
    }
    if (this.context !== undefined) {
      this.timer = setInterval(() => this.tick(), this.foreground ? 100 : 500);
    }
  }

  async play(library: Library, track: Track): Promise<void> {
    const index = library.tracks.indexOf(track);
    if (index < 0) {
      return;
    }
    const generation = ++this.epoch;
    this.queues.set(generation, library.tracks);
    // Do not gate the new track or its file header on AVSession activation.
    native.play(generation, library.tracks.length, index);
    this.tick();
    try {
      await this.prepareSession();
    } catch (_) {
      this.systemMessage = '系统播控初始化失败 ' + this.sessionLog;
      hilog.error(DOMAIN, TAG, 'AVSession initialization failed');
    }
    if (generation !== this.epoch || this.context === undefined) {
      this.queues.delete(generation);
      return;
    }
    this.publishedKey = '';
    this.tick();
  }

  /**
   * Put back the queue and position from the last run, paused. Nothing is
   * opened until the user presses play.
   */
  restore(library: Library, track: Track, place: SavedPlace): void {
    const index = library.tracks.indexOf(track);
    if (index < 0 || native.snapshot().running > 0) {
      return;
    }
    native.command(Command.SetMode, place.mode);
    const generation = ++this.epoch;
    this.queues.set(generation, library.tracks);
    const known = place.rate > 0 && place.positionMs > 0;
    native.restore(generation, library.tracks.length, index,
      known ? Math.min(4294967295, Math.round(place.positionMs)) : 0, known ? place.rate : 1);
    this.tick();
  }

  /**
   * The library from the last run, with the queue put back paused where it
   * stopped. Runs once; the page and the card buttons share the result.
   */
  restoreLast(): Promise<RestoredLibrary | undefined> {
    if (this.restored === undefined) {
      this.restored = this.loadLast();
    }
    return this.restored;
  }

  private async loadLast(): Promise<RestoredLibrary | undefined> {
    const restored = await store.restoreLibrary();
    if (restored !== undefined && restored.usable && restored.library.tracks.length > 0) {
      const place = await store.loadPlace();
      const track = place !== undefined ?
        restored.library.tracks.find((t: Track) => t.uri === place.uri) : undefined;
      if (place !== undefined && track !== undefined) {
        this.restore(restored.library, track, place);
      }
    }
    return restored;
  }

  /** A home screen card button. Before anything was played, resume the last queue. */
  async fromCard(method: string): Promise<void> {
    this.cardCalls++;
    this.lastCard = method;
    if (native.snapshot().running === 0) {
      await this.restoreLast();
    }
    const state = native.snapshot();
    if (method === 'toggle') {
      this.command(state.playIntent > 0 ? Command.Pause : Command.Resume);
    } else if (method === 'next') {
      this.command(Command.Next);
    } else if (method === 'previous') {
      this.command(Command.Previous);
    }
  }

  /** Save where playback is, at most every 5 s unless forced. */
  private rememberPlace(state: NativeStatus, force: boolean): void {
    const track = this.track(state);
    // Both window and ability teardown can run. Stop clears the native clock
    // but retains the queue. Never overwrite the bookmark with an empty clock.
    if (track === undefined || !state.running || !state.sourceRate ||
      (!force && Date.now() - this.placeSavedAt < 5000)) {
      return;
    }
    const place = new SavedPlace();
    place.uri = track.uri;
    place.positionMs = Math.round(state.positionMs);
    place.rate = state.sourceRate;
    place.mode = state.mode;
    const key = place.uri + '/' + Math.floor(place.positionMs / 1000) + '/' + place.mode;
    this.placeSavedAt = Date.now();
    if (key !== this.placeKey) {
      this.placeKey = key;
      store.savePlace(place);
    }
  }

  command(kind: Command, value: number = 0): void {
    if (kind === Command.Pause || kind === Command.Stop) {
      this.rememberPlace(native.snapshot(), true);
    }
    if (kind === Command.Resume && this.session === undefined && this.context !== undefined) {
      // A restored queue starts without the system media session.
      this.prepareSession().then(() => {
        this.publishedKey = '';
        this.tick();
      }).catch(() => {
        this.systemMessage = '系统播控初始化失败 ' + this.sessionLog;
        hilog.error(DOMAIN, TAG, 'AVSession initialization failed');
      });
    }
    native.command(kind, Math.max(0, Math.min(4294967295, Math.round(value))));
    if (kind !== Command.Visual && this.context !== undefined) {
      this.tick();
    }
  }

  queue(status: NativeStatus): Track[] {
    return this.queues.get(status.generation) ?? [];
  }

  selectIndex(status: NativeStatus, index: number): void {
    const list = new Library();
    list.tracks = this.queue(status);
    if (index >= 0 && index < list.tracks.length) {
      this.play(list, list.tracks[index]);
    }
  }

  /** The prompt for a problem the listener has not seen yet, once per notice. */
  takeNotice(status: NativeStatus): string | undefined {
    if (!status.noticeSeq || status.noticeSeq === this.noticeSeen) {
      return undefined;
    }
    this.noticeSeen = status.noticeSeq;
    const title = this.queues.get(status.generation)?.[status.noticeTrack]?.title;
    const reason = problemText(status.noticeKind, status.noticeValue);
    return title ? '无法播放《' + title + '》：' + reason : '无法播放：' + reason;
  }

  track(status: NativeStatus): Track | undefined {
    return this.queues.get(status.generation)?.[status.track];
  }

  // Read the playback frame clock on the tap, not the latest UI timer tick.
  lyricOffsetForTap(status: NativeStatus, lineMs: number): number | undefined {
    const current = native.snapshot();
    if (!current.outputRate || current.generation !== status.generation || current.track !== status.track) {
      return undefined;
    }
    return Math.round(current.positionMs) - lineMs;
  }

  private tick(): void {
    const state = native.snapshot();
    this.route.update(state.streamId);
    const track = this.track(state);
    if (track !== undefined) {
      const key = state.generation + '/' + state.track;
      if (this.metadataKey !== key) {
        this.metadataKey = key;
        this.details = new TrackDetails(track);
        this.loadMetadata(key, track, ++this.detailRevision);
        for (const id of this.queues.keys()) {
          if (id < state.generation) {
            this.queues.delete(id);
          }
        }
      }
      this.publish(key, state);
      const shown = this.details;
      if (shown !== undefined) {
        const lyric = this.lyricAt(state, shown);
        widget.show(shown, state.playIntent > 0, lyric[0], lyric[1]);
      }
      if (state.playIntent > 0) {
        this.rememberPlace(state, false);
      }
    }
    // Keep background playback alive through the drain and renderer handoff.
    this.taskWanted = state.running > 0 && (state.playIntent > 0 || state.focusLost > 0);
    if (this.taskWanted !== this.continuous && !this.taskBusy && Date.now() >= this.taskRetryAt) {
      this.updateTask();
    }
    this.listener?.(state, this.details);
  }

  /** The line being sung and the next one ('' without lyrics). */
  private lyricAt(state: NativeStatus, details: TrackDetails): string[] {
    const lines = details.lyrics;
    const index = currentLine(lines, state.positionMs, this.track(state)?.lyricOffsetMs ?? 0);
    return [index >= 0 ? lines[index].text : '', index + 1 < lines.length ? lines[index + 1].text : ''];
  }

  private sessionFailed(what: string, error: BusinessError): void {
    this.sessionErrors++;
    this.sessionLog = what + '推送失败 ' + describe(error);
    hilog.warn(DOMAIN, TAG, 'AVSession update failed');
  }

  /** The window was destroyed (the app was swiped away): keep the place, stop playing. */
  stopForExit(): void {
    if (this.context === undefined) {
      return;
    }
    this.command(Command.Stop);
  }

  private async loadMetadata(key: string, track: Track, revision: number): Promise<void> {
    try {
      const details = await readDetails(track);
      // A → B → A may complete in any order, including before a queued native notice.
      const current = native.snapshot();
      if (revision === this.detailRevision && key === this.metadataKey &&
        key === current.generation + '/' + current.track) {
        this.details = details;
        this.publishedKey = '';
        this.tick();
      } else {
        await details.cover?.release();
      }
    } catch (_) {
      hilog.warn(DOMAIN, TAG, 'Track metadata unavailable');
    }
  }

  private publish(key: string, state: NativeStatus): void {
    const session = this.session;
    const details = this.details;
    if (session === undefined || details === undefined) {
      return;
    }
    const elapsedTime = Math.round(state.positionMs);
    const updateTime = Date.now();
    const activity = state.playing > 0 ? avSession.PlaybackState.PLAYBACK_STATE_PLAY :
      state.running > 0 ? avSession.PlaybackState.PLAYBACK_STATE_PAUSE : avSession.PlaybackState.PLAYBACK_STATE_STOP;
    const loopMode = systemMode(state.mode);
    // The line being sung, for system surfaces that show one line (lock screen,
    // live views); `lyric` carries the whole LRC for those that sync it themselves.
    const line = this.lyricAt(state, details)[0];
    // Push position on seeks, state changes, and once per second during playback.
    const stamp = key + '/' + activity + '/' + loopMode + '/' + Math.floor(elapsedTime / 1000);
    if (this.publishedKey === stamp && line === this.lyricShown) {
      return;
    }
    const previous = this.publishedKey;
    this.publishedKey = stamp;
    if (!previous.startsWith(key + '/') || line !== this.lyricShown) {
      this.lyricShown = line;
      const metadata: avSession.AVMetadata = {
        assetId: key,
        title: details.title,
        artist: details.artist,
        album: details.album,
        duration: Math.round(state.durationMs || details.duration),
        mediaImage: details.cover,
        lyric: details.lyricText || undefined,
        singleLyricText: line || undefined
      };
      session.setAVMetadata(metadata).catch((error: BusinessError) => this.sessionFailed('元数据', error));
    }
    if (previous === stamp) {
      return;
    }
    session.setAVPlaybackState({
      state: activity, position: { elapsedTime: elapsedTime, updateTime: updateTime }, loopMode: loopMode, speed: 1
    }).catch((error: BusinessError) => this.sessionFailed('播放状态', error));
  }

  private async updateTask(): Promise<void> {
    const context = this.context;
    const launch = this.launch;
    if (context === undefined || launch === undefined) {
      return;
    }
    this.taskBusy = true;
    const requested = this.taskWanted;
    try {
      if (requested) {
        await backgroundTaskManager.startBackgroundRunning(context, backgroundTaskManager.BackgroundMode.AUDIO_PLAYBACK, launch);
      } else {
        await backgroundTaskManager.stopBackgroundRunning(context);
      }
      this.continuous = requested;
      this.taskRetryAt = 0;
    } catch (_) {
      this.systemMessage = requested ? '后台播放任务启动失败' : '后台播放任务停止失败';
      hilog.error(DOMAIN, TAG, '%{public}s', this.systemMessage);
      // Keep the recorded state, so that a later tick retries, at most every 5 s.
      this.taskRetryAt = Date.now() + 5000;
    } finally {
      this.taskBusy = false;
    }
  }

  /** What the system holds for our media session, read back through its controller. */
  private async sessionReport(): Promise<string> {
    const session = this.session;
    let text = '系统播控 ' + (session === undefined ? '未创建' : '已创建') +
      (this.sessionLog ? ' · ' + this.sessionLog : '') + ' · 推送失败 ' + this.sessionErrors;
    if (session === undefined) {
      return text;
    }
    try {
      const controller = await session.getController();
      try {
        const active = await controller.isActive();
        const playback = await controller.getAVPlaybackState();
        text += ' · 系统读回：激活 ' + (active ? '是' : '否') + ' · 状态 ' + playback.state;
      } finally {
        await controller.destroy();
      }
    } catch (error) {
      text += ' · 读回失败 ' + describe(error);
    }
    return text;
  }

  async diagnosticSummary(): Promise<string> {
    const state = native.snapshot();
    return [
      'qyplayer 播放诊断',
      'Rust 状态 ' + (state.loaded > 0 ? '已加载' : '未初始化'),
      '播放模式 ' + modeName(state.mode) + ' · 序号 ' + (state.track + 1) + '/' + this.queue(state).length,
      '本次队列跳过 ' + state.skipped + ' · 本进程尾帧等待回退 ' + state.estimatedDrains,
      'MP3 结尾比声明短 ' + state.mp3Shortfall + ' 样本 · 尾部数据 ' + (state.mp3Trailing ? '有，未读取' : '无'),
      '文件头 ' + state.fileRate + ' Hz / ' + state.fileBits + ' bit',
      '解码 PCM ' + state.sourceRate + ' Hz / ' + state.sourceBits + ' bit',
      '流读回 ' + state.readRate + ' Hz / 格式码 ' + state.readSample + ' / ' + state.readChannels + ' 声道',
      '输出请求 OHAudio ' + state.outputRate + ' Hz / ' + state.outputBits + ' bit',
      '建流时 ' + streamEffectLabel(state.streamEffect),
      '直通能力 ' + directLabel(state.direct) + ' · 低功耗通路 ' + offloadLabel(state.offload),
      '系统空间音频 ' + (AppStorage.get<boolean>('qySpatial') ? '开启' : '未开启或未知'),
      '最近的问题 ' + (state.noticeSeq ? '第 ' + (state.noticeTrack + 1) + ' 首 · ' + problemText(state.noticeKind, state.noticeValue) : '无'),
      '播放错误 ' + (state.error ? '有' : '无'),
      '播放设备类型 ' + (AppStorage.get<string>('qyRoute') || '未报告'),
      '最终硬件参数 未确认',
      '封面律动 ' + (AppStorage.get<string>('qyPulseReport') || '尚未采集'),
      '桌面卡片 ' + widget.report() + ' · 按钮收到 ' + this.cardCalls + (this.lastCard ? '（最近 ' + this.lastCard + '）' : ''),
      await this.sessionReport(),
      '队列帧数 ' + state.queued + ' · 本次播放最低余量 ' + (state.queueLowMs >= 0 ? state.queueLowMs + ' ms' : '未测得'),
      '软件欠载 ' + state.underruns + ' · 系统音频服务欠载 ' + state.systemUnderruns,
      '进程 RSS 峰值 KiB ' + native.peakRss(),
      '可视化偏好 ' + (AppStorage.get<boolean>('qyMotion') === false ? '静态' : '动态'),
      '系统减少动画 ' + (AppStorage.get<boolean>('qyReduceMotion') ? '开启' : '未开启'),
      this.systemMessage
    ].join('\n');
  }

  async exportDiagnostics(context: common.UIAbilityContext, summary: string, detailed: boolean = false): Promise<boolean> {
    const options = new picker.DocumentSaveOptions();
    options.newFileNames = [detailed ? 'qyplayer-diagnostics-system.txt' : 'qyplayer-diagnostics.txt'];
    const files = await new picker.DocumentViewPicker(context).save(options);
    if (files.length === 0) {
      return false;
    }
    try {
      const file = await fs.open(files[0], fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC);
      try {
        await fs.write(file.fd, summary);
        if (!detailed) { return true; }
        await fs.write(file.fd, '\n\n---- 系统音频服务快照（AudioDebuggingManager，格式随系统版本变化）----\n');
        try {
          // The audio service appends its own text: every renderer of this process
          // (including the native OHAudio stream), its pipe, volume and device.
          audio.getAudioManager().getDebuggingManager().printAppInfo(file.fd);
        } catch (_) {
          await fs.write(file.fd, '（本机系统未提供）\n');
        }
      } finally {
        await fs.close(file);
      }
    } catch (_) {
      throw new Error('无法写入播放诊断');
    }
    return true;
  }

  destroy(): void {
    this.command(Command.Stop);
    this.command(Command.Visual, 0);
    this.taskWanted = false;
    if (this.continuous && !this.taskBusy) {
      this.updateTask();
    }
    this.context = undefined;
    this.listener = undefined;
    this.restartTimer();
    this.route.stop();
    native.clearResolver();
    this.session?.destroy().catch(() => hilog.warn(DOMAIN, TAG, 'AVSession release failed'));
    this.session = undefined;
    this.publishedKey = '';
    this.metadataKey = '';
    this.detailRevision++;
    this.details = undefined;
    this.queues.clear();
    // The process can outlive this ability (a card button starts a new one):
    // the next start must restore the queue again, not reuse this result.
    this.restored = undefined;
  }
}

export const playback = new Playback();
